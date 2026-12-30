#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Team home and workspace home, driven through the calls the home pages' buttons, menus and
/// forms make (TeamHomeViews.swift). A home is `workspace`, a team key (`TNG`) or a cycle
/// (`TNG/3`). Resources and pages are named by title. One verb, `homes <sub> <args>` (`home` is the default-home verb, Automation+Workspace.swift):
///
///     homes open <home>                         open the workspace home or a team's home (Overview)
///     homes tab <KEY> overview|documents|members  the team home's tab pills
///     homes group on|off                        the Documents tab's "Group by cycle" pill
///     homes list <home>                         prints pinned items, then each section and the rest
///     homes form <home>|link|section            open a cycle's "Add a link" form, or "New section"
///     homes find <home>|<text>                  what the "Pin a document…" field offers for a text
///     homes add <home>|<text>                   pin what a text, link or drop names (its first offer)
///     homes numbers <home>                      ask the server for the page's numbers and print them
///     homes metric <home>|<open|started|completed|created|overdue|dueSoon>   the issues behind a number
///     homes agents <home>[|<state>]             the board of agents, as a state's number opens it
///     homes layout <home>                       the widgets in rows; `*` marks half width
///     homes customize <home>|on|done|cancel|reset   the Customize bar's buttons
///     homes widget <kind>|half|full|remove|add|up|down|<kind to drop it on>   change a widget while customizing
///     homes weekly on|off                       the activity charts' Weeks
///     homes fill <url>|<label>                  type into the open link form
///     homes submit                              the open form's Add / Create section button
///     homes link <home>|<url>|<label>[|pin]     the link form, filled and submitted
///     homes page <home>|<title>[|pin]           "Add" › "Add a page" › that page
///     homes newpage <home>|<title>              "Add" › "New page" (placed with the home and added to it)
///     homes pin <home>|<title> / home unpin <home>|<title>   a resource's Pin / Unpin
///     homes movepin <home>|<title>|<index>      a pinned card's Move left / Move right, to that index
///     homes section <home>|<name>               "New section"
///     homes into <home>|<title>|<section or ->  a resource's "Move to section"
///     homes rensection <home>|<name>|<new>   a section's "Rename section…"
///     homes delsection <home>|<name>            a section's "Delete section"
///     homes remove <home>|<title>               a resource's "Remove from home"
///     homes members <KEY>                       the Members tab's rows
///     homes docs <KEY>                          the Documents tab's groups and rows
///     homes cycle <title>|<KEY/n or ->          a team page's "Cycle" menu
///     homes cycledoc <KEY/n>|<title>            a cycle's Documents "+" (opens the page)
///     homes cycleinfo <KEY/n>                   open the cycle with its details sidebar; prints its pages and links
///     homes dragsection <home>|<name>|<index>   drop a dragged section at that place (writes sort_order)
///     homes dragitem <home>|<title>|<section or ->|<index>   drop a dragged item into a section's list at that place
///     homes dragpin <home>|<title>|<index>      drop a dragged pinned card at that place
///     homes linkedpage <title>                  `[[` › New page from whatever editor is open; prints where it went
extension Automation {
    func homeVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "homes" else { return nil }
        let ws = app.workspace
        let ui = TeamHomeUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: homes <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")

        func cycle(_ spec: String) -> Cycle? {
            let p = spec.split(separator: "/").map(String.init)
            guard p.count == 2, let t = ws.team(forKey: p[0]), let n = Int(p[1]) else { return nil }
            return ws.cycles(team: t.id).first { $0.number == n }
        }
        func home(_ s: String) -> HomeKind? {
            if s.lowercased() == "workspace" { return .workspace }
            if s.contains("/") { return cycle(s).map { .cycle($0.id) } }
            return ws.team(forKey: s).map { .team($0.id) }
        }
        func page(_ title: String) -> TangentKit.Document? {
            ws.documents.values.filter { $0.title.lowercased() == title.lowercased() || $0.id == title }.sorted { $0.createdAt < $1.createdAt }.first
        }
        func resource(_ h: HomeKind, _ title: String) -> HomeResource? {
            ws.homeResources(home: h).first { ws.homeTitle($0).lowercased() == title.lowercased() || $0.url == title }
        }
        func show(_ h: HomeKind) {
            switch h {
            case .workspace: app.go(.home)
            case .team(let t): ui.tabs[t] = .overview; app.go(.teamHome(t))
            case .cycle(let c): app.go(.cycle(c)); CycleUI.shared.sidebar = true
            }
        }
        func line(_ r: HomeResource) -> String {
            ws.homeTitle(r) + (r.documentId != nil ? " [page]" : r.issueId != nil ? " [issue]" : r.projectId != nil ? " [project]" : r.viewId != nil ? " [view]" : " <\(r.url ?? "")>") + (r.pinned ? " pin=\(r.pinOrder.map { String(format: "%g", $0) } ?? "-")" : "")
        }
        func listing(_ h: HomeKind) -> String {
            var out = ["Pinned: " + ws.pinnedResources(home: h).map { ws.homeTitle($0) }.joined(separator: ", ")]
            for s in ws.homeSections(home: h) {
                out.append("§ \(s.name): " + ws.homeListItems(home: h, section: s.id).map(line).joined(separator: "; "))
            }
            out.append("Other: " + ws.homeListItems(home: h, section: nil).map(line).joined(separator: "; "))
            return out.joined(separator: "\n")
        }

        switch sub {
        case "open":
            guard let h = home(rest) else { return "error no home \(rest)" }
            show(h)
            return "ok \(app.title)"
        case "tab":
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 2, let t = ws.team(forKey: p[0]), let tab = TeamHomeTab(rawValue: p[1]) else { return "error usage: homes tab <KEY> overview|documents|members" }
            ui.tabs[t.id] = tab
            app.go(.teamHome(t.id))
            return "ok \(tab.title)"
        case "group":
            ui.groupByCycle = rest != "off"
            return "ok group by cycle \(ui.groupByCycle)"
        case "list":
            guard let h = home(rest) else { return "error no home \(rest)" }
            return listing(h)
        case "form":
            guard let h = home(f[0]), f.count > 1 else { return "error usage: homes form <home>|link|pin|section" }
            show(h)
            if f[1] == "section" { ui.addingSection = h; ui.sectionName = "" } else { ui.startLink(h, pinned: f[1] == "pin") }
            return "ok"
        case "find":
            guard f.count > 1, let h = home(f[0]) else { return "error usage: homes find <home>|<text>" }
            return ws.homePinSuggestions(f[1], home: h).map { "\($0)" }.joined(separator: "\n")
        case "add":
            guard f.count > 1, let h = home(f[0]) else { return "error usage: homes add <home>|<text>" }
            guard let pin = ws.homePin(from: f[1]) ?? ws.homePinSuggestions(f[1], home: h).first else { return "error nothing found" }
            return ws.homePinTrouble(pin, home: h).map { "error \($0)" } ?? ws.addHomePin(pin, home: h).map { "ok \($0)" } ?? "error not pinned"
        case "numbers":
            guard let h = home(rest) else { return "error no home \(rest)" }
            await HomePageUI.shared.load(app, h)
            guard let s = HomePageUI.shared.summary(app, h) else { return "error \(HomePageUI.shared.trouble(app, h) == .oldServer ? "old server" : "no answer")" }
            let g = s.glance
            return "open=\(g.open) started=\(g.started) completed=\(g.completed.now)/\(g.completed.before) created=\(g.created.now)/\(g.created.before) overdue=\(g.overdue) soon=\(g.dueSoon) "
                + AgentCard.State.allCases.map { "\($0.rawValue)=\(s.agents?.column($0).count ?? 0) " }.joined() + "projects=\(s.projects.total)/\(s.projects.inTrouble) topics=\(s.topics.count) documents=\(s.documents.count) updates=\(s.updates.count)"
        case "agents":
            guard let h = home(f[0]) else { return "error usage: homes agents <home>[|<state>]" }
            HomeAgents.openBoard(app, h, f.count > 1 ? AgentCard.State(rawValue: f[1]) : nil)
            return "ok \(AgentFilterUI.work.filter.stored ?? "")"
        case "metric":
            guard f.count > 1, let h = home(f[0]), let m = HomeMetric(rawValue: f[1]) else { return "error usage: homes metric <home>|<metric>" }
            guard let week = HomePageUI.shared.summary(app, h)?.weekStart else { return "error ask for the numbers first" }
            let found = ws.homeIssues(m, team: h.teamId, weekStart: week)
            return "\(found.count): " + found.prefix(20).map(ws.identifier).joined(separator: ", ")
        case "layout":
            guard let h = home(rest) else { return "error no home \(rest)" }
            let l = HomePageUI.shared.layout(ws, h)
            return l.rows().map { $0.map { $0.rawValue + (l.width($0) == .half ? "*" : "") }.joined(separator: " | ") }.joined(separator: "\n")
        case "customize":
            guard f.count > 1, let h = home(f[0]) else { return "error usage: homes customize <home>|on|done|cancel|reset" }
            let p = HomePageUI.shared
            switch f[1] {
            case "on": show(h); p.arrange(ws, h)
            case "done": p.save(ws)
            case "cancel": p.cancel()
            case "reset": p.draft = .standard
            default: return "error usage: homes customize <home>|on|done|cancel|reset"
            }
            return "ok arranging=\(p.arranging != nil)"
        case "widget":
            guard f.count > 1, let k = HomeWidgetKind(rawValue: f[0]), HomePageUI.shared.arranging != nil else { return "error start with homes customize <home>|on" }
            var l = HomePageUI.shared.draft
            switch f[1] {
            case "half": l.setWidth(k, .half)
            case "full": l.setWidth(k, .full)
            case "remove": l.remove(k)
            case "add": l.add(k)
            case "up": l.step(k, by: -1)
            case "down": l.step(k, by: 1)
            default:
                guard let onto = HomeWidgetKind(rawValue: f[1]) else { return "error unknown change \(f[1])" }
                l.move(k, onto: onto)
            }
            HomePageUI.shared.draft = l
            return "ok " + l.widgets.map(\.name).joined(separator: " ")
        case "weekly":
            HomePageUI.shared.weekly = rest != "off"
            return "ok"
        case "fill":
            if ui.addingSection != nil { ui.sectionName = f[0]; return "ok" }
            guard ui.addingLink != nil else { return "error no form open" }
            ui.linkURL = f[0]
            if f.count > 1 { ui.linkLabel = f[1] }
            return "ok valid=\(ui.linkValid)"
        case "submit":
            if ui.addingSection != nil { return ui.submitSection(ws).map { "ok section \($0)" } ?? "error a section needs a name" }
            return ui.submitLink(ws).map { "ok link \($0)" } ?? "error no valid link"
        case "link":
            guard f.count >= 3, let h = home(f[0]) else { return "error usage: homes link <home>|<url>|<label>[|pin]" }
            ui.startLink(h, pinned: f.count > 3 && f[3] == "pin")
            ui.linkURL = f[1]; ui.linkLabel = f[2]
            guard let id = ui.submitLink(ws) else { return "error not a link: \(f[1])" }
            return "ok \(id)"
        case "page":
            guard f.count >= 2, let h = home(f[0]), let d = page(f[1]) else { return "error usage: homes page <home>|<title>[|pin]" }
            guard let id = ws.addHomeDocument(home: h, documentId: d.id, pinned: f.count > 2 && f[2] == "pin") else {
                return "error \(d.title) is not offered on this home (offered: \(ws.homeDocumentCandidates(home: h).map(\.title).joined(separator: ", ")))"
            }
            return "ok \(id)"
        case "newpage":
            guard f.count >= 2, let h = home(f[0]) else { return "error usage: homes newpage <home>|<title>" }
            guard let id = HomeActions.newPage(app, home: h, title: f[1], open: false) else { return "error could not create" }
            return "ok \(id) \(ws.placeTitle(ws.place(ofDocument: id)))"
        case "pin", "unpin":
            guard f.count >= 2, let h = home(f[0]), let r = resource(h, f[1]) else { return "error no such item" }
            ws.setHomePinned(r.id, sub == "pin")
            return "ok " + ws.pinnedResources(home: h).map { ws.homeTitle($0) }.joined(separator: ", ")
        case "movepin":
            guard f.count >= 3, let h = home(f[0]), let r = resource(h, f[1]), let i = Int(f[2]) else { return "error usage: homes movepin <home>|<title>|<index>" }
            ws.movePin(r.id, to: i)
            return "ok " + ws.pinnedResources(home: h).map { ws.homeTitle($0) }.joined(separator: ", ")
        case "dragsection":
            guard f.count >= 3, let h = home(f[0]), let i = Int(f[2]),
                  let sec = ws.homeSections(home: h).first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error usage: homes dragsection <home>|<name>|<index>" }
            ws.moveHomeSection(sec.id, to: i)
            return "ok " + ws.homeSections(home: h).map { "\($0.name)(\(String(format: "%g", $0.sortOrder)))" }.joined(separator: ", ")
        case "dragitem":
            guard f.count >= 4, let h = home(f[0]), let r = resource(h, f[1]), let i = Int(f[3]) else { return "error usage: homes dragitem <home>|<title>|<section or ->|<index>" }
            let sid = f[2] == "-" ? nil : ws.homeSections(home: h).first { $0.name.lowercased() == f[2].lowercased() }?.id
            if f[2] != "-" && sid == nil { return "error no section \(f[2])" }
            ws.moveHomeResource(r.id, toSection: sid, at: i)
            return "ok " + ws.homeListItems(home: h, section: sid).map { ws.homeTitle($0) }.joined(separator: ", ")
        case "dragpin":
            guard f.count >= 3, let h = home(f[0]), let r = resource(h, f[1]), let i = Int(f[2]) else { return "error usage: homes dragpin <home>|<title>|<index>" }
            ws.movePin(r.id, to: i)
            return "ok " + ws.pinnedResources(home: h).map { ws.homeTitle($0) }.joined(separator: ", ")
        case "linkedpage":
            let ctx = app.linkedPageContext
            guard let id = MarkdownEditorController.createPage(rest), let d = ws.documents[id] else { return "error not created" }
            return "ok context=\(ctx) place=\(d.place)"
        case "section":
            guard f.count >= 2, let h = home(f[0]) else { return "error usage: homes section <home>|<name>" }
            ui.addingSection = h; ui.sectionName = f[1]
            return ui.submitSection(ws).map { "ok \($0)" } ?? "error a section needs a name"
        case "into":
            guard f.count >= 3, let h = home(f[0]), let r = resource(h, f[1]) else { return "error usage: homes into <home>|<title>|<section or ->" }
            let s = f[2] == "-" ? nil : ws.homeSections(home: h).first { $0.name.lowercased() == f[2].lowercased() }?.id
            if f[2] != "-" && s == nil { return "error no section \(f[2])" }
            ws.moveHomeResource(r.id, toSection: s)
            return "ok"
        case "rensection":
            guard f.count >= 3, let h = home(f[0]), let s = ws.homeSections(home: h).first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error usage: homes rensection <home>|<name>|<new name>" }
            ws.renameHomeSection(s.id, f[2])
            return "ok " + ws.homeSections(home: h).map(\.name).joined(separator: ", ")
        case "delsection":
            guard f.count >= 2, let h = home(f[0]), let s = ws.homeSections(home: h).first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error no section" }
            ws.deleteHomeSection(s.id)
            return "ok"
        case "remove":
            guard f.count >= 2, let h = home(f[0]), let r = resource(h, f[1]) else { return "error no such item" }
            ws.deleteHomeResource(r.id)
            return "ok"
        case "members":
            guard let t = ws.team(forKey: rest) else { return "error unknown team" }
            return ws.homeMembers(team: t.id).map { u in
                let m = ws.membership(team: t.id, user: u.id)
                return "\(u.name) <\(u.email ?? "")> \(m?.role == "owner" ? "Owner" : "Member")"
            }.joined(separator: "\n")
        case "docs":
            guard let t = ws.team(forKey: rest) else { return "error unknown team" }
            return ws.teamDocumentGroups(t.id, byCycle: ui.groupByCycle && t.cyclesEnabled).map { g in
                "\(g.title): " + g.documents.map(\.title).joined(separator: ", ")
            }.joined(separator: "\n")
        case "cycle":
            guard f.count >= 2, let d = page(f[0]) else { return "error usage: homes cycle <title>|<KEY/n or ->" }
            let c = f[1] == "-" ? nil : cycle(f[1])
            if f[1] != "-" && c == nil { return "error no cycle \(f[1])" }
            ws.setDocumentCycle(d.id, cycleId: c?.id)
            return "ok \(ws.documents[d.id]?.cycleId.flatMap { ws.cycles[$0]?.displayName } ?? "no cycle")"
        case "cycledoc":
            guard f.count >= 2, let c = cycle(f[0]) else { return "error usage: homes cycledoc <KEY/n>|<title>" }
            guard let id = ws.createCycleDocument(cycleId: c.id, title: f[1]) else { return "error could not create" }
            return "ok \(id)"
        case "cycleinfo":
            guard let c = cycle(rest) else { return "error no cycle \(rest)" }
            show(.cycle(c.id))
            return "Documents: " + ws.documents(ofCycle: c.id).map(\.title).joined(separator: ", ")
                + "\nLinks: " + ws.homeResources(home: .cycle(c.id)).map(line).joined(separator: "; ")
        default:
            return "error unknown homes command '\(sub)'"
        }
    }
}
#endif
