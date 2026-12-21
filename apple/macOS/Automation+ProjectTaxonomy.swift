#if DEBUG
import Foundation
import TangentKit

/// Project statuses, project labels and groups, dependencies and the timeline's drags
/// (`Shared/ProjectTaxonomyViews.swift`, `Shared/ProjectTimeline.swift`), driven through the
/// same calls the menus, fields and gesture handlers make. One verb, `ptax <sub> <args>`
/// (`<set>` is `ws` for the workspace's or a team key):
///
///     ptax settings | ptax team-settings <KEY>        open Settings › Projects / a team's settings
///     ptax statuses <set>                             the set in order: `name:type:color`
///     ptax status-add <set>|<name>|<type>|<color>     the type's + button, then the name field
///     ptax status-edit <set>|<name>|name=…|description=…|color=…   the row's fields and color menu
///     ptax status-up <set>|<name>  ptax status-down <set>|<name>    the row's arrows
///     ptax status-delete <set>|<name>                 the row's trash button
///     ptax team-statuses <KEY>|on|off                 "Own project statuses"
///     ptax set-status <project>|<status name>         the status picker
///     ptax status-of <project>                        name, type, id of the project's status
///     ptax labels <set>                               `Group[single|multi]: a,b | c`
///     ptax group-add <set>|<name>|single|multi        "New group" (+ its type picker)
///     ptax group-type <set>|<group>|single|multi      the group's type picker
///     ptax label-add <set>|<name>|<group or ->|<color>   "New label" / "Add label to <group>"
///     ptax label-delete <set>|<name>
///     ptax label-toggle <project>|<label name>        the project's label picker (merged by name)
///     ptax project-labels <project>
///     ptax filter-label <name>|clear  ptax filter-dep <any|blocking|blockedBy|violated>|clear
///     ptax group <grouping>[|<label group>]           Grouping / Group by label group
///     ptax columns <group,group>|none                 Label group columns
///     ptax list                                       the Projects page as listed, by group, with columns
///     ptax issue-filter-label <label>|clear           issue filter "Project labels"
///     ptax issues                                     identifiers the open issue list shows
///     ptax dep-add <blocker>|<blocked>                "Blocking…" on the blocker (the sidebar's menu)
///     ptax dep-remove <blocker>|<blocked>             a chip's or line's "Remove dependency"
///     ptax deps <project>                             blocked by / blocking, with `!` when violated
///     ptax link <from>|<to>                           a link drawn from <from>'s bar end onto <to>
///     ptax drag <project>|<days>[|chain|hold|all]     a bar dragged by days (hold: ⌘, all: ⇧)
///     ptax lines                                      the timeline's dependency lines and their colour
///     ptax ms-add <project>|<YYYY-MM-DD>              a row's "Add milestone on …"
///     ptax ms-drag <milestone>|<days>[|one|all]       a diamond dragged (all: ⇧)
///     ptax ms-select <milestone>                      ⇧- or ⌘-click a diamond
///     ptax ms-clear                                   clear the milestone selection
///     ptax ms-delete <milestone>                      the diamond's "Delete milestone"
///     ptax ms-delete-selected                         ⌘⌫ on the timeline: delete the selected (⌘Z brings them back)
///     ptax hit <project>|end|body|left|ms:<name>|<x>,<y>   what a drag starting there on the bar does (TimelineHit)
///     ptax route <blocker>|<blocked>                  the line's corner points (DependencyRoute) and whether it crosses a bar
///     ptax line-menu <blocker>|<blocked>|close        click the line: its open-or-remove menu
///     ptax milestones <project>                       name@date for each
extension Automation {
    func projectTaxonomyVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "ptax" else { return nil }
        let ws = app.workspace
        let ui = app.projectUI
        let ti = TimelineInteraction.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: ptax <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        func fv(_ i: Int) -> String { i < f.count ? f[i] : "" }

        func project(_ name: String) -> Project? { ws.projects.values.first { $0.name.lowercased() == name.lowercased() } }
        /// `ws` → nil (the workspace's), a team key → the team id; `.none` when unknown.
        func setOwner(_ s: String) -> String?? {
            if s.lowercased() == "ws" { return .some(nil) }
            guard let t = ws.team(forKey: s) else { return .none }
            return .some(t.id)
        }
        func status(_ set: String?, _ name: String) -> ProjectStatusDef? {
            ws.projectStatusSet(team: set).first { $0.name.lowercased() == name.lowercased() }
        }
        func label(_ set: String?, _ name: String) -> ProjectLabel? {
            ws.projectLabels.values.first { $0.teamId == set && $0.name.lowercased() == name.lowercased() }
        }
        func milestone(_ name: String) -> Milestone? { ws.milestones.values.first { $0.name.lowercased() == name.lowercased() } }
        func settle() async { try? await Task.sleep(nanoseconds: 150_000_000) }

        switch sub {
        case "settings":
            app.go(.settings(.projects))
            if rest == "labels" { await settle(); app.settingsScrollTarget = "project-labels" }
            return "ok"
        case "team-settings":
            guard let t = ws.team(forKey: fv(0)) else { return "error unknown team" }
            app.go(.settings(.team(t.id)))
            await settle()
            app.settingsScrollTarget = f.count > 1 ? "project-\(fv(1))" : "projects"
            return "ok"
        case "statuses":
            guard let o = setOwner(rest) else { return "error unknown set" }
            return ws.projectStatusSet(team: o).map { "\($0.name):\($0.type.rawValue):\($0.color)\($0.description.map { " (\($0))" } ?? "")" }.joined(separator: ", ")
        case "status-add":
            guard let o = setOwner(fv(0)), let type = ProjectStatus(rawValue: fv(2)) else { return "error usage: status-add <set>|<name>|<type>|<color>" }
            let id = ws.createProjectStatus(team: o, name: fv(1), type: type, color: fv(3).isEmpty ? type.color : fv(3))
            return "ok \(id)"
        case "status-edit":
            guard let o = setOwner(fv(0)), let s = status(o, fv(1)) else { return "error unknown status" }
            var row: Row = [:]
            for kv in f.dropFirst(2) {
                let parts = kv.split(separator: "=", maxSplits: 1).map(String.init)
                guard parts.count == 2, ["name", "description", "color"].contains(parts[0]) else { return "error field=value: name, description, color" }
                row[parts[0]] = .string(parts[1])
            }
            ws.updateProjectStatus(s.id, row); return "ok"
        case "status-up", "status-down":
            guard let o = setOwner(fv(0)), let s = status(o, fv(1)) else { return "error unknown status" }
            let peers = ws.projectStatusSet(team: o).filter { $0.type == s.type }
            guard let i = peers.firstIndex(where: { $0.id == s.id }) else { return "error" }
            if sub == "status-up" { guard i > 0 else { return "error first" }; ws.moveProjectStatus(s.id, before: peers[i - 1].id) }
            else { guard i + 1 < peers.count else { return "error last" }; ws.moveProjectStatus(s.id, before: i + 2 < peers.count ? peers[i + 2].id : nil) }
            return "ok"
        case "status-delete":
            guard let o = setOwner(fv(0)), let s = status(o, fv(1)) else { return "error unknown status" }
            guard ws.canDeleteProjectStatus(s.id) else { return "error each type keeps one status (button disabled)" }
            ws.deleteProjectStatus(s.id); return "ok"
        case "team-statuses":
            guard let t = ws.team(forKey: fv(0)) else { return "error unknown team" }
            ws.setTeamProjectStatusesCustom(t.id, fv(1) == "on"); return "ok"
        case "set-status":
            guard let p = project(fv(0)) else { return "error unknown project" }
            guard let s = ws.projectStatusSet(for: p).first(where: { $0.name.lowercased() == fv(1).lowercased() }) else {
                return "error not in this project's set: " + ws.projectStatusSet(for: p).map(\.name).joined(separator: ", ")
            }
            ws.setProjectStatus(p.id, statusId: s.id); return "ok"
        case "status-of":
            guard let p = project(rest) else { return "error unknown project" }
            let d = ws.statusDef(of: p)
            return "status=\(d?.name ?? "-") type=\(p.status.rawValue) set=\(ws.statusSetOwner(for: p).flatMap { ws.teams[$0]?.key } ?? "workspace") id=\(p.statusId ?? "-")"
        case "labels":
            guard let o = setOwner(rest) else { return "error unknown set" }
            let scope = ws.projectLabels.values.filter { $0.teamId == o }
            let groups = scope.filter(\.isGroup).sorted { $0.name < $1.name }.map { g in
                "\(g.name)[\(g.exclusive ? "single" : "multi")]: " + ws.projectLabels(inGroup: g.id).map(\.name).joined(separator: ",")
            }
            let loose = scope.filter { !$0.isGroup && $0.parentId == nil }.map(\.name).sorted()
            return (groups + (loose.isEmpty ? [] : [loose.joined(separator: ",")])).joined(separator: " | ")
        case "group-add":
            guard let o = setOwner(fv(0)) else { return "error unknown set" }
            return "ok " + ws.createProjectLabel(name: fv(1), color: "#8A8F98", teamId: o, isGroup: true, exclusive: fv(2) != "multi")
        case "group-type":
            guard let o = setOwner(fv(0)), let g = label(o, fv(1)), g.isGroup else { return "error unknown group" }
            ws.updateProjectLabel(g.id, ["exclusive": .bool(fv(2) != "multi")]); return "ok"
        case "label-add":
            guard let o = setOwner(fv(0)) else { return "error unknown set" }
            let parent = fv(2) == "-" || fv(2).isEmpty ? nil : label(o, fv(2))?.id
            if fv(2) != "-" && !fv(2).isEmpty && parent == nil { return "error unknown group" }
            return "ok " + ws.createProjectLabel(name: fv(1), color: fv(3).isEmpty ? "#6E79D6" : fv(3), teamId: o, parentId: parent)
        case "label-delete":
            guard let o = setOwner(fv(0)), let l = label(o, fv(1)) else { return "error unknown label" }
            ws.deleteProjectLabel(l.id); return "ok"
        case "label-toggle":
            guard let p = project(fv(0)) else { return "error unknown project" }
            let merged = ws.mergedProjectLabels(ws.availableProjectLabels(for: p))
            guard let m = merged.first(where: { $0.name.lowercased() == fv(1).lowercased() }) else { return "error not offered: " + merged.map(\.name).joined(separator: ",") }
            ws.toggleMergedProjectLabel(p.id, m)
            await settle()
            return "ok " + (ws.projects[p.id]?.labelIds.compactMap { ws.projectLabels[$0]?.name } ?? []).joined(separator: ",")
        case "project-labels":
            guard let p = project(rest) else { return "error unknown project" }
            return p.labelIds.compactMap { id in ws.projectLabels[id].map { l in "\(l.name)\(l.teamId.flatMap { ws.teams[$0]?.key }.map { "@\($0)" } ?? "")" } }.joined(separator: ",")
        case "filter-label":
            if rest == "clear" { ui.filter.conditions.removeAll { $0.field == .label }; return "ok" }
            let merged = ws.mergedProjectLabels(Array(ws.projectLabels.values))
            guard let m = merged.first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error unknown label" }
            for id in m.ids where !ui.filter.values(.label).contains(id) { ui.filter.toggle(.label, id) }
            return "ok"
        case "filter-dep":
            if rest == "clear" { ui.filter.conditions.removeAll { $0.field == .dependency }; return "ok" }
            guard DependencyFilter(rawValue: rest) != nil else { return "error any|blocking|blockedBy|violated|clear" }
            ui.filter.toggle(.dependency, rest); return "ok"
        case "group":
            guard let g = ProjectGrouping(rawValue: fv(0)) else { return "error grouping" }
            if g == .labelGroup {
                guard let grp = ws.projectLabelGroups.first(where: { $0.name.lowercased() == fv(1).lowercased() }) else { return "error unknown label group" }
                ui.labelGroupId = grp.id
            }
            ui.grouping = g; return "ok"
        case "columns":
            if rest == "none" { ui.labelGroupColumns = []; return "ok" }
            let ids = rest.split(separator: ",").compactMap { n in ws.projectLabelGroups.first { $0.name.lowercased() == n.lowercased() }?.id }
            ui.labelGroupColumns = ids; return "ok \(ids.count)"
        case "list":
            let base = ws.projects.values.filter { $0.isLive }
            let list = ui.arranged(ws.projects(Array(base), matching: ui.filter), in: ws)
            return ws.projectGroups(list, by: ui.grouping, labelGroupId: ui.labelGroupId).filter { !$0.projects.isEmpty }.map { g in
                "\(g.title): " + g.projects.map { p in
                    let cols = ui.labelGroupColumns.map { c in ws.labels(of: p, inGroup: c).map(\.name).joined(separator: "+") }
                    return p.name + (cols.isEmpty ? "" : "[" + cols.joined(separator: ";") + "]")
                }.joined(separator: ",")
            }.joined(separator: " | ")
        case "issue-filter-label":
            var vf = app.viewFilter
            vf.conditions.removeAll { $0.field == .projectLabel }
            if rest != "clear" {
                guard let l = ws.mergedProjectLabels(Array(ws.projectLabels.values)).first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error unknown label" }
                vf.conditions.append(FilterCondition(.projectLabel, .in, [l.ids.first]))
            }
            app.viewFilter = vf; return "ok"
        case "issues":
            let shown = ws.issues.values.filter { app.viewFilter.matches($0, in: ws) && (app.filter.teamId == nil || $0.teamId == app.filter.teamId) }
            return shown.map { ws.identifier($0) }.sorted().joined(separator: ",")
        case "dep-add":
            guard let a = project(fv(0)), let b = project(fv(1)) else { return "error unknown project" }
            guard ws.addDependency(blocker: a.id, blocked: b.id) != nil else { return "error refused (loop or already linked)" }
            return "ok"
        case "dep-remove":
            guard let a = project(fv(0)), let b = project(fv(1)),
                  let r = ws.projectRelations.values.first(where: { $0.projectId == a.id && $0.relatedProjectId == b.id }) else { return "error no such dependency" }
            ws.removeDependency(r.id); return "ok"
        case "deps":
            guard let p = project(rest) else { return "error unknown project" }
            let name = { (id: String) in ws.projects[id]?.name ?? id }
            let by = ws.blockedBy(p.id).map { name($0.projectId) + (ws.isViolated($0) ? "!" : "") }
            let ing = ws.blocking(p.id).map { name($0.relatedProjectId) + (ws.isViolated($0) ? "!" : "") }
            return "blockedBy=\(by.joined(separator: ",")) blocking=\(ing.joined(separator: ",")) facts=\(ws.dependencyFacts(p.id).joined(separator: ","))"
        case "link":
            guard let a = project(fv(0)), let b = project(fv(1)) else { return "error unknown project" }
            let id = TimelineActions.linkDropped(ws, from: a.id, to: b.id)
            return id == nil ? "error \(ti.last)" : "ok \(ti.last)"
        case "drag":
            guard let p = project(fv(0)), let days = Int(fv(1)) else { return "error usage: drag <project>|<days>[|chain|hold|all]" }
            let mode = RescheduleMode(rawValue: fv(2).isEmpty ? "chain" : fv(2)) ?? .chain
            TimelineActions.barDropped(ws, p.id, days: days, mode: mode)
            return "ok \(ti.last)"
        case "lines":
            let name = { (id: String) in ws.projects[id]?.name ?? id }
            return ws.projectRelations.values.sorted { $0.createdAt < $1.createdAt }.map { r in
                "\(name(r.projectId))→\(name(r.relatedProjectId)) \(ws.isViolated(r) ? "red" : "blue")"
            }.joined(separator: ", ")
        case "ms-add":
            guard let p = project(fv(0)), fv(1).count == 10 else { return "error usage: ms-add <project>|<YYYY-MM-DD>" }
            TimelineActions.milestoneAdded(ws, p.id, day: fv(1), name: f.count > 2 ? fv(2) : "New milestone")
            return "ok \(ti.last)"
        case "ms-drag":
            guard let m = milestone(fv(0)), let days = Int(fv(1)) else { return "error usage: ms-drag <milestone>|<days>[|one|all]" }
            let ids = TimelineActions.milestoneDragSet(ws, m, shift: fv(2) == "all")
            TimelineActions.milestonesDropped(ws, ids: ids, days: days)
            return "ok \(ti.last)"
        case "ms-select":
            guard let m = milestone(rest) else { return "error unknown milestone" }
            ti.selectedMilestones = MilestoneSelection.click(ti.selectedMilestones, m.id, extend: true)
            return "ok \(ti.selectedMilestones.count) selected"
        case "ms-clear":
            ti.selectedMilestones = []; return "ok"
        case "ms-delete":
            guard let m = milestone(rest) else { return "error unknown milestone" }
            TimelineActions.milestonesDeleted(ws, ids: [m.id]); return "ok \(ti.last)"
        case "ms-delete-selected":
            guard app.deleteSelectedMilestones() else { return "error nothing selected on the timeline" }
            return "ok \(ti.last)"
        case "hit":
            guard let p = project(fv(0)) else { return "error unknown project" }
            let scale = ProjectTimeline.scale(Array(ws.projects.values), ws, zoom: ui.zoom)
            guard let span = scale.bar(start: p.startDate, target: p.targetDate) else { return "error no bar" }
            let g = TimelineBar.geometry(p, ws, scale: scale, props: Set(ui.timelineProperties), width: max(CGFloat(span.width), 14), height: 26)
            let at: CGPoint
            switch fv(1) {
            case "end": at = CGPoint(x: g.width, y: g.height / 2)
            case "body": at = CGPoint(x: g.width / 3, y: g.height / 2)
            case "left": at = CGPoint(x: 2, y: g.height / 2)
            case let s where s.hasPrefix("ms:"):
                guard let m = milestone(String(s.dropFirst(3))), let x = g.milestones.first(where: { $0.id == m.id })?.x else { return "error no such diamond" }
                at = CGPoint(x: x, y: g.height / 2)
            case let s:
                let xy = s.split(separator: ",").compactMap { Double($0) }
                guard xy.count == 2 else { return "error usage: hit <project>|end|body|left|ms:<name>|<x>,<y>" }
                at = CGPoint(x: xy[0], y: xy[1])
            }
            switch g.hit(at) {
            case .link: return "link"
            case .bar: return "bar"
            case .none: return "none"
            case .milestone(let id): return "milestone \(ws.milestones[id]?.name ?? id)"
            }
        case "route", "line-menu":
            guard let a = project(fv(0)), let b = project(fv(1)) else { return "error unknown project" }
            guard let fa = ti.frames[a.id], let fb = ti.frames[b.id] else { return "error open the timeline first" }
            let r = DependencyRoute.route(from: fa, to: fb)
            if sub == "route" {
                let pts = r.points.map { "\(Int($0.x)),\(Int($0.y))" }.joined(separator: " ")
                let crossed = ti.frames.filter { r.crosses($0.value) }.compactMap { ws.projects[$0.key]?.name }.sorted()
                return "\(r.isCurve ? "curve" : "around") \(pts); crosses: \(crossed.isEmpty ? "none" : crossed.joined(separator: ","))"
            }
            if fv(2) == "close" { ti.lineMenu = nil; return "ok" }
            guard let rel = ws.projectRelations.values.first(where: { $0.projectId == a.id && $0.relatedProjectId == b.id }) else { return "error no such dependency" }
            // A click on the middle of the line's longest straight run.
            let seg = r.segments.max { hypot($0.0.x - $0.1.x, $0.0.y - $0.1.y) < hypot($1.0.x - $1.1.x, $1.0.y - $1.1.y) }!
            ti.lineMenu = (rel.id, TimelineDependencyLayer.midpoint(seg.0, seg.1))
            return "ok"

        case "milestones":
            guard let p = project(rest) else { return "error unknown project" }
            return ws.milestones(of: p.id).map { "\($0.name)@\($0.targetDate ?? "-")" }.joined(separator: ", ")
        default:
            return "error unknown ptax command '\(sub)'"
        }
    }
}
#endif
