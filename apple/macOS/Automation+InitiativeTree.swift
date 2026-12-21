#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Sub-initiatives, labels, tabs, the milestone filter, the graph, update changes, the combined
/// feed and team initiatives, driven through the same calls the views make
/// (InitiativeTreeViews.swift, TeamInitiativesSidebar.swift). One verb, `itree <sub> <args>`:
///
///     itree tree [active|planned|completed]   the overview's nested rows: depth, name, context, fold, projects and health
///     itree nest <child>|<parent>             drop <child> onto <parent> in the list (the row's drop handler)
///     itree unnest <child>|<parent>           "Remove parent" › <parent>
///     itree fold <name>                       the row's chevron (collapse / expand, mine)
///     itree direct on|off                     Projects › Display › "Show only direct projects"
///     itree projects <name>                   the page's project list as shown (tab, filters), with "via"
///     itree rollup <name>                     descendant projects and active health counts
///     itree label-new <name>[|<group>]        Settings › Initiative labels › New label (in a group)
///     itree group-new <name>|single|multi     Settings › Initiative labels › New group
///     itree label <initiative>|<label>        the Labels chip: toggle a label
///     itree tab <initiative>|<preset>         "+" › a preset (In progress, At risk or off track, Planned, Led by me)
///     itree tabopen <initiative>|<tab or all> click a tab
///     itree milestone next|completed|<text>   the milestone filter (scope and text; empty text clears)
///     itree graph <initiative>[|<project>]    the graph's curves (last value of each); a project name focuses it
///     itree hover <yyyy-mm-dd>                the graph's hover at that week: each project's value
///     itree feed on|off                       Updates › Display › "Include sub-initiative and project updates"
///     itree feedlist <initiative>             the Updates tab's update cards in order, with where each comes from
///     itree changes <initiative>              each update's carried changes, and what the next one will carry
///     itree team <key>                        the team sidebar's Initiatives entry (overview led by that team)
///     itree pin <key> on|off                  the team menu's "Show initiatives in sidebar"
///     itree scroll sub|graph|projects|top     scroll the initiative page to a section
///     itree labels-page                       open Settings › Projects, scrolled to initiative labels
///     itree drop <child>[@<from>]|<target|top> a row's drag dropped on a row or the top level (the one drop handler)
///     itree flat                              whether the overview's tree is off (T toggles it: `key t`)
///     itree tabs <initiative>                 the initiative's tabs with their filters (* open)
///     itree tabedit|tabdelete <i>|<tab>       the tab menu's Edit filters / Delete tab
///     itree tabrename <i>|<tab>|<name>        the tab menu's Rename…
///     itree tabmove <i>|<tab>|left|right      the tab menu's Move left / Move right
///     itree tabdrag <i>|<tab>|<before tab>    drop one tab on another
///     itree tabfilter <field>|<value>         the filter menu's item while editing; tabsave: Save
extension Automation {
    func initiativeTreeVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "itree" else { return nil }
        let ws = app.workspace
        let tui = InitiativeTreeUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: itree <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        func initiative(_ name: String) -> Initiative? {
            ws.initiatives.values.first { $0.name.lowercased() == name.lowercased() || $0.identifier?.lowercased() == name.lowercased() }
        }
        func project(_ name: String) -> Project? { ws.projects.values.first { $0.name.lowercased() == name.lowercased() } }
        func health(_ h: [ProjectHealth?: Int]) -> String {
            ProjectHealth.allCases.compactMap { k in h[k].map { "\(k.rawValue)=\($0)" } }.joined(separator: " ")
        }
        func settle() async { try? await Task.sleep(for: .milliseconds(250)) }

        switch sub {
        case "tree":
            let section = InitiativeSection(rawValue: rest) ?? InitiativeUI.shared.section
            InitiativeUI.shared.section = section
            app.go(.initiatives)
            await settle()
            let rows = ws.initiativeTree(in: section, matching: tui.teamFilter.map { t in { $0.leadTeamId == t } })
            return rows.map { r in
                let i = ws.initiatives[r.initiativeId]
                return String(repeating: "  ", count: r.depth) + (r.hasChildren ? (r.expanded ? "▾ " : "▸ ") : "  ")
                    + "\(i?.name ?? "?")\(r.context ? " (context)" : "") projects=\(ws.rolledUpProjects(r.initiativeId).count) \(health(ws.healthRollup(r.initiativeId)))"
            }.joined(separator: "\n")
        case "nest", "unnest":
            guard f.count == 2, let c = initiative(f[0]), let p = initiative(f[1]) else { return "error usage: itree \(sub) <child>|<parent>" }
            if sub == "nest" {
                if let why = ws.nestingProblem(c.id, under: p.id) { return "refused: \(why)" }
                ws.addParent(p.id, to: c.id)
            } else {
                ws.removeParent(p.id, from: c.id)
            }
            await settle()
            return "\(c.name) parents=[\(ws.parentIds(of: c.id).compactMap { ws.initiatives[$0]?.name }.joined(separator: ", "))]"
        case "fold":
            guard let i = initiative(rest) else { return "error no initiative \(rest)" }
            ws.toggleCollapsed(i.id)
            await settle()
            return "collapsed=[\(ws.initiativeTreeOptions.collapsed.compactMap { ws.initiatives[$0]?.name }.joined(separator: ", "))]"
        case "direct", "feed":
            var o = ws.initiativeTreeOptions
            if sub == "direct" { o.directProjectsOnly = rest == "on" } else { o.includeSubUpdates = rest == "on" }
            ws.setInitiativeTreeOptions(o)
            await settle()
            let n = ws.initiativeTreeOptions
            return "directProjectsOnly=\(n.directProjectsOnly) includeSubUpdates=\(n.includeSubUpdates)"
        case "projects":
            guard let i = initiative(rest) else { return "error no initiative \(rest)" }
            let list = app.initiativeProjectsShown(i.id, tab: tui.tab[i.id])
            return list.map { p in
                let via = ws.isInherited(p.id, in: i.id) ? ws.descendantIds(of: i.id).first { d in ws.projects(inInitiative: d).contains { $0.id == p.id } }.flatMap { ws.initiatives[$0]?.name } : nil
                return "\(p.name)\(via.map { " via \($0)" } ?? "") next=\(ws.nextMilestone(of: p.id)?.name ?? "-") done=[\(ws.completedMilestones(of: p.id).map(\.name).joined(separator: ", "))]"
            }.joined(separator: "\n")
        case "rollup":
            guard let i = initiative(rest) else { return "error no initiative \(rest)" }
            return "projects=[\(ws.rolledUpProjects(i.id).map(\.name).joined(separator: ", "))] direct=[\(ws.rolledUpProjects(i.id, directOnly: true).map(\.name).joined(separator: ", "))] health: \(health(ws.healthRollup(i.id)))"
        case "label-new":
            let group = f.count > 1 ? ws.initiativeLabels.values.first { $0.isGroup && $0.name.lowercased() == f[1].lowercased() }?.id : nil
            ws.createInitiativeLabel(name: f[0], color: ProjectIconPicker.colors[ws.initiativeLabels.count % ProjectIconPicker.colors.count], groupId: group)
            await settle()
            return "labels=[\(ws.initiativeLabels.values.map { $0.name + ($0.isGroup ? "(group)" : "") }.sorted().joined(separator: ", "))]"
        case "group-new":
            guard f.count == 2 else { return "error usage: itree group-new <name>|single|multi" }
            ws.createInitiativeLabelGroup(name: f[0], exclusive: f[1] != "multi", color: "#6E79D6")
            await settle()
            return "groups=[\(ws.initiativeLabelGroups.map { "\($0.name) \($0.exclusive ? "single" : "multi")" }.joined(separator: ", "))]"
        case "label":
            guard f.count == 2, let i = initiative(f[0]), let l = ws.initiativeLabels.values.first(where: { !$0.isGroup && $0.name.lowercased() == f[1].lowercased() })
            else { return "error usage: itree label <initiative>|<label>" }
            ws.toggleInitiativeLabel(i.id, l.id)
            await settle()
            let now = ws.initiatives[i.id]?.labelIds.compactMap { ws.initiativeLabels[$0]?.name } ?? []
            return "\(i.name) labels=[\(now.joined(separator: ", "))]\(ws.lastError.map { " error=\($0)" } ?? "")"
        case "tab":
            guard f.count == 2, let i = initiative(f[0]) else { return "error usage: itree tab <initiative>|<preset>" }
            let conds: [ProjectCondition]
            switch f[1].lowercased() {
            case "in progress": conds = [ProjectCondition(.projectStatus, .in, ["started"])]
            case "at risk", "at risk or off track": conds = [ProjectCondition(.health, .in, ["at_risk", "off_track"])]
            case "planned": conds = [ProjectCondition(.projectStatus, .in, ["planned", "backlog"])]
            case "led by me": conds = [ProjectCondition(.lead, .in, [ws.meId])]
            default: return "error presets: In progress, At risk, Planned, Led by me"
            }
            let id = ws.createInitiativeTab(i.id, name: f[1], filter: ProjectFilter(conditions: conds))
            tui.tab[i.id] = id
            InitiativeUI.shared.tab = .overview
            app.go(.initiative(i.id))
            await settle()
            return "tabs=[\(ws.initiativeTabs(i.id).map(\.name).joined(separator: ", "))] open=\(f[1])"
        case "tabopen":
            guard f.count == 2, let i = initiative(f[0]) else { return "error usage: itree tabopen <initiative>|<tab or all>" }
            tui.tab[i.id] = f[1].lowercased() == "all" ? nil : ws.initiativeTabs(i.id).first { $0.name.lowercased() == f[1].lowercased() }?.id
            InitiativeUI.shared.tab = .overview
            app.go(.initiative(i.id))
            await settle()
            return "open=\(tui.tab[i.id].flatMap { ws.views[$0]?.name } ?? "All projects")"
        case "milestone":
            guard f.count == 2, let scope = MilestoneScope(rawValue: f[0]) else { return "error usage: itree milestone next|completed|<text>" }
            tui.milestoneScope = scope
            tui.milestoneText = f[1]
            await settle()
            return "milestone \(scope.rawValue) \"\(f[1])\""
        case "graph":
            guard let i = initiative(f[0]) else { return "error no initiative \(f[0])" }
            InitiativeUI.shared.tab = .overview
            app.go(.initiative(i.id))
            tui.graphFocus = f.count > 1 ? project(f[1])?.id : nil
            var events: [String: [ProgressEvent]] = [:]
            for p in ws.rolledUpProjects(i.id) { events[p.id] = (try? await app.sync.projectProgress(p.id)) ?? [] }
            var cal = Calendar(identifier: .iso8601)
            cal.timeZone = .current
            let curves = InitiativeGraph.curves(events, now: Date(), calendar: cal)
            await settle()
            return curves.map { c in "\(ws.projects[c.projectId]?.name ?? "?") weeks=\(c.points.count) last=\(Int(((c.points.last?.completed ?? 0) * 100).rounded()))%" }
                .joined(separator: "\n") + "\nfocus=\(tui.graphFocus.flatMap { ws.projects[$0]?.name } ?? "-")"
        case "hover":
            guard let d = ISO8601DateFormatter().date(from: rest + "T12:00:00Z") else { return "error usage: itree hover yyyy-mm-dd" }
            tui.graphHover = d
            await settle()
            return "hover \(rest)"
        case "feedlist":
            guard let i = initiative(rest) else { return "error no initiative \(rest)" }
            InitiativeUI.shared.tab = .updates
            app.go(.initiative(i.id))
            await settle()
            return ws.initiativeFeed(i.id, includeChildren: ws.initiativeTreeOptions.includeSubUpdates).map { u in
                switch u {
                case .initiative(let x): "initiative \(ws.initiatives[x.initiativeId]?.name ?? "?"): \(x.health.rawValue) \(x.body.prefix(50))"
                case .project(let x): "project \(ws.projects[x.projectId]?.name ?? "?"): \(x.health.rawValue) \(x.body.prefix(50))"
                }
            }.joined(separator: "\n")
        case "changes":
            guard let i = initiative(rest) else { return "error no initiative \(rest)" }
            let activity = (try? await app.sync.initiativeActivity(i.id)) ?? []
            let lines = ws.initiativeUpdates(for: i.id).map { u in "\(u.body.prefix(30)): [\(u.changes.map { ws.describe($0) }.joined(separator: "; "))]" }
            return (lines + ["next: [\(ws.pendingChanges(i.id, activity: activity).map { ws.describe($0) }.joined(separator: "; "))]"]).joined(separator: "\n")
        case "team":
            guard let t = ws.team(forKey: rest) else { return "error no team \(rest)" }
            tui.teamFilter = t.id
            app.go(.initiatives)
            await settle()
            return "led by \(t.name): [\(ws.initiatives(ledBy: t.id).map(\.name).joined(separator: ", "))]"
        case "pin":
            let parts = rest.split(separator: " ").map(String.init)
            guard parts.count == 2, let t = ws.team(forKey: parts[0]) else { return "error usage: itree pin <key> on|off" }
            ws.setShowsInitiativesInSidebar(team: t.id, parts[1] == "on")
            await settle()
            return "sidebar teams=[\(ws.initiativeTreeOptions.sidebarTeams.compactMap { ws.teams[$0]?.key }.joined(separator: ", "))]"
        case "scroll":
            tui.scrollTarget = rest == "top" ? nil : "init-\(rest)"
            await settle()
            return "scrolled \(rest)"
        case "labels-page":
            app.go(.settings(.projects))
            await settle()
            app.settingsScrollTarget = "initiative-labels"
            await settle()
            return "settings projects; initiative labels=\(ws.initiativeLabels.count)"
        case "drop":
            // The row's (or the top level's) drop handler, given a payload that went through an
            // item provider the way a drag's does.
            guard f.count == 2 else { return "error usage: itree drop <child>[@<from>]|<target or top>" }
            let ends = f[0].components(separatedBy: "@")
            guard let c = initiative(ends[0]) else { return "error no initiative \(ends[0])" }
            let from = ends.count > 1 ? initiative(ends[1])?.id : nil
            let target: String? = f[1].lowercased() == "top" ? nil : initiative(f[1])?.id
            if f[1].lowercased() != "top", target == nil { return "error no initiative \(f[1])" }
            let provider = NSItemProvider(object: InitiativeDrag.payload(c.id, from: from) as NSString)
            let carried: String? = await withCheckedContinuation { k in
                _ = provider.loadObject(ofClass: NSString.self) { obj, _ in k.resume(returning: (obj as? NSString).map(String.init)) }
            }
            guard let carried else { return "error the payload did not transfer" }
            let ok = app.dropInitiatives([carried], onto: target)
            await settle()
            return "\(ok ? "dropped" : "refused\(tui.lastError.map { ": \($0)" } ?? "")") payload=\(carried) \(c.name) parents=[\(ws.parentIds(of: c.id).compactMap { ws.initiatives[$0]?.name }.joined(separator: ", "))]"
        case "flat":
            return "flat=\(ws.initiativeTreeOptions.flat)"
        case "tabs":
            guard let i = initiative(rest) else { return "error no initiative \(rest)" }
            return ws.initiativeTabs(i.id).map { v in
                let f = ViewJSON.decode(ProjectFilter.self, v.filtersJSON) ?? ProjectFilter()
                return "\(v.name)\(tui.tab[i.id] == v.id ? " *" : "") filters=[\(f.conditions.map { "\($0.field.rawValue) \($0.values.map { $0 ?? "none" }.joined(separator: ","))" }.joined(separator: "; "))]"
            }.joined(separator: "\n")
        case "tabrename", "tabmove", "tabdrag", "tabdelete", "tabedit":
            guard f.count >= 2, let i = initiative(f[0]), let v = ws.initiativeTabs(i.id).first(where: { $0.name.lowercased() == f[1].lowercased() })
            else { return "error usage: itree \(sub) <initiative>|<tab>[|…]" }
            InitiativeUI.shared.tab = .overview
            app.go(.initiative(i.id))
            switch sub {
            case "tabrename":
                guard f.count == 3 else { return "error usage: itree tabrename <initiative>|<tab>|<name>" }
                tui.draftTabName = f[2]; tui.renamingTab = v.id
                await settle()
                ws.renameInitiativeTab(v.id, tui.draftTabName); tui.renamingTab = nil   // the alert's Rename
            case "tabmove":
                guard f.count == 3, ["left", "right"].contains(f[2]) else { return "error usage: itree tabmove <initiative>|<tab>|left|right" }
                ws.moveInitiativeTab(v.id, by: f[2] == "left" ? -1 : 1)
            case "tabdrag":
                guard f.count == 3, let b = ws.initiativeTabs(i.id).first(where: { $0.name.lowercased() == f[2].lowercased() }) else { return "error usage: itree tabdrag <initiative>|<tab>|<before tab>" }
                ws.moveTab(v.id, before: b.id)   // the tab's drop handler
            case "tabdelete":
                app.deleteInitiativeTab(i.id, v.id)
            default:
                app.editInitiativeTabFilters(i.id, v.id)
            }
            await settle()
            return "tabs=[\(ws.initiativeTabs(i.id).map(\.name).joined(separator: ", "))] editing=\(tui.editingTab.flatMap { ws.views[$0]?.name } ?? "-")\(ws.lastError.map { " error=\($0)" } ?? "")"
        case "tabfilter":
            // The filter menu's item while a tab is being edited: toggles one value.
            guard f.count == 2, tui.editingTab != nil, let field = ProjectCondition.Field(rawValue: f[0]) else { return "error usage: itree tabfilter <field>|<value> (while editing a tab)" }
            tui.draftFilter.toggle(field, f[1] == "none" ? nil : f[1])
            await settle()
            return "draft=[\(tui.draftFilter.conditions.map { "\($0.field.rawValue) \($0.values.map { $0 ?? "none" }.joined(separator: ","))" }.joined(separator: "; "))]"
        case "tabsave":
            guard let id = tui.editingTab else { return "error not editing a tab" }
            app.saveInitiativeTabFilters(id)
            await settle()
            return "saved \(ws.views[id]?.name ?? id)\(ws.lastError.map { " error=\($0)" } ?? "")"
        default:
            return "error unknown itree sub '\(sub)'"
        }
    }
}
#endif
