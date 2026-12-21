#if DEBUG
import Foundation
import TangentKit

/// Project properties, the project list, milestones and composer suggestions, driven through
/// the same calls the views make. One verb, `proj <sub> <args>`:
///
///     proj info <project>                         identifier, priority, teams, members, dates, deleted
///     proj priority <project>|<priority>          the overview's priority chip
///     proj member <project>|<person>              the members menu (toggles)
///     proj lead-team <project>|<KEY>              the teams menu's "Lead team"
///     proj teams <project>|<KEY,KEY>              the teams menu
///     proj date <project>|start|target|<YYYY-MM-DD or ->|<day|month|quarter|half|year>
///     proj delete <project> | proj restore <project> | proj purge <project>
///     proj group none|priority|status|target      list options › Grouping
///     proj period <title>|none                    list options › Target date ("Q1 2027")
///     proj deleted on|off                         list options › Recently deleted
///     proj select <project,project>|none          ⌘-click rows
///     proj bulk-priority <priority>               the selection bar's priority
///     proj drop <project,…>|<group title>[|<before project>]   a drag onto a group or row
///     proj list                                   the project list as shown (groups and order)
///     proj picker <ISSUE-ID>                      the issue's project menu, in order
///     proj links <project> | proj link-label <project>|<current label>|<new label or ->
///     proj team-tab <KEY>|all                     on the open project's issues
///     proj visible                                identifiers of the listed issues
///     proj milestones                             the open project's milestones: percent, focus
///     proj ms-move <milestone>|<index>  proj ms-date <milestone>|<YYYY-MM-DD or ->  proj ms-date-open <milestone>|-
///     proj ms-reorder <milestone>|<before milestone>   a row dropped on another row (the row's drop handler)
///     proj ms-rename <milestone>|<name>  proj ms-delete <milestone>   the row's context menu
///     proj ms-copy-link <milestone>               "Copy link" (automated runs never touch the clipboard)
///     proj open-link <tangent://…>                open a link as the system would hand it over
///     proj ms-convert <milestone>                 "Convert to project"
///     proj ms-drop <ID,ID>|<milestone>            issues dropped on the milestone rail
///     proj suggestions                            the composer's suggested milestones
///     proj suggest-pick <milestone>               click a suggestion
extension Automation {
    func projectsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "proj" else { return nil }
        let ws = app.workspace
        let ui = app.projectUI
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: proj <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")

        func project(_ name: String) -> Project? {
            ws.projects.values.first { $0.name.lowercased() == name.lowercased() }
        }
        func priority(_ s: String) -> Priority? {
            Priority.allCases.first { $0.title.lowercased() == s.lowercased() || ($0 == .none && s.lowercased() == "none") }
        }
        func milestone(_ name: String) -> Milestone? {
            let pid: String? = if case .project(let id) = app.destination { id } else { nil }
            return ws.milestones.values.filter { pid == nil || $0.projectId == pid }.first { $0.name.lowercased() == name.lowercased() }
        }
        func issue(_ ident: String) -> String? {
            ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() }?.id
        }
        func info(_ p: Project) -> String {
            let teams = ws.projectTeams(p.id).map(\.key).joined(separator: ",")
            let members = p.memberIds.compactMap { ws.users[$0]?.name }.joined(separator: ",")
            let date = { (d: String?, r: DateResolution) in d.map { "\($0)(\(r.rawValue)) \(FuzzyDateChip.text($0, r) ?? "")" } ?? "-" }
            return "identifier=\(p.identifier ?? "-") priority=\(p.priority.title) lead=\(p.leadId.flatMap { ws.users[$0]?.name } ?? "-") "
                + "teams=\(teams.isEmpty ? "-" : teams) leadTeam=\(p.leadTeamId.flatMap { ws.teams[$0]?.key } ?? "-") members=\(members.isEmpty ? "-" : members) "
                + "start=\(date(p.startDate, p.startResolution)) target=\(date(p.targetDate, p.targetResolution)) "
                + "deleted=\(p.deletedAt == nil ? "no" : "\(ws.daysUntilPurge(p))d-left")"
        }
        /// The projects the open project list shows, in its groups.
        func shownGroups() -> [ProjectGroup] {
            let teamId: String? = if case .projects(let t) = app.destination { t } else { nil }
            let all = teamId.map { ws.projects(team: $0) } ?? ws.sortedProjects
            let list = ui.filtered(all, in: ws)
            return ws.projectGroups(list, by: ui.grouping == .none ? .none : ui.grouping)
        }

        switch sub {
        case "info":
            guard let p = project(rest) else { return "error unknown project" }
            return info(p)
        case "priority":
            guard f.count == 2, let p = project(f[0]), let pr = priority(f[1]) else { return "error usage: proj priority <project>|<priority>" }
            ws.setProjectPriority([p.id], pr)
        case "member":
            guard f.count == 2, let p = project(f[0]), let u = ws.users.values.first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error unknown project or person" }
            ws.toggleProjectMember(p.id, u.id)
        case "lead-team":
            guard f.count == 2, let p = project(f[0]), let t = ws.team(forKey: f[1]) else { return "error unknown project or team" }
            ws.setLeadTeam(p.id, t.id)
        case "teams":
            guard f.count == 2, let p = project(f[0]) else { return "error unknown project" }
            ws.updateProject(p.id, ["team_ids": .from(f[1].split(separator: ",").compactMap { ws.team(forKey: String($0))?.id })])
        case "date":
            guard f.count >= 3, let p = project(f[0]), ["start", "target"].contains(f[1]) else { return "error usage: proj date <project>|start|target|<day>|<resolution>" }
            let res = f.count > 3 ? DateResolution(rawValue: f[3]) ?? .day : .day
            ws.setProjectDate(p.id, target: f[1] == "target", day: f[2] == "-" ? nil : f[2], resolution: res)
        case "delete", "restore", "purge":
            guard let p = project(rest) else { return "error unknown project" }
            switch sub {
            case "delete": ws.deleteProject(p.id)
            case "restore": ws.restoreProject(p.id)
            default: ws.deleteProjectForever(p.id)
            }
        case "group":
            guard let g = ProjectGrouping(rawValue: rest) else { return "error grouping none|priority|status|target" }
            ui.grouping = g
        case "period":
            if rest == "none" { ui.period = nil } else {
                let all = ws.sortedProjects
                guard let p = ws.targetPeriods(all).first(where: { $0.title.lowercased() == rest.lowercased() }) else {
                    return "error periods: \(ws.targetPeriods(all).map(\.title).joined(separator: ", "))"
                }
                ui.period = p
            }
        case "deleted":
            ui.showDeleted = rest == "on"
        case "select":
            ui.selection = rest == "none" ? [] : Set(rest.split(separator: ",").compactMap { project(String($0))?.id })
        case "bulk-priority":
            guard let pr = priority(rest), !ui.selection.isEmpty else { return "error nothing selected or unknown priority" }
            ws.setProjectPriority(Array(ui.selection), pr)
        case "drop":
            guard f.count >= 2 else { return "error usage: proj drop <projects>|<group>[|<before>]" }
            let ids = f[0].split(separator: ",").compactMap { project(String($0))?.id }
            guard let g = shownGroups().first(where: { $0.title.lowercased() == f[1].lowercased() }) else { return "error no group '\(f[1])'" }
            let before = f.count > 2 ? project(f[2])?.id : nil
            guard ui.drop(ws, ids: ids, into: g, before: before) else { return "error drop refused" }
        case "list":
            return shownGroups().map { g in "\(g.title): " + g.projects.map { "\($0.name)[\($0.priority.title)]" }.joined(separator: ", ") }.joined(separator: " | ")
        case "picker":
            guard let id = issue(rest), let i = ws.issues[id] else { return "error unknown issue" }
            return ws.rankedProjects(team: i.teamId).map { $0.status.isClosed ? "\($0.name)(closed)" : $0.name }.joined(separator: ", ")
        case "links":
            guard let p = project(rest) else { return "error unknown project" }
            return ws.links(ofProject: p.id).map { "\($0.label) -> \($0.url)" }.joined(separator: " | ")
        case "link-label":
            guard f.count == 3, let p = project(f[0]), let l = ws.links(ofProject: p.id).first(where: { $0.label.lowercased() == f[1].lowercased() }) else { return "error unknown link" }
            ws.updateProjectLink(l.id, ["label": f[2] == "-" ? .null : .string(f[2])])
        case "team-tab":
            guard case .project(let pid) = app.destination else { return "error no project open" }
            if rest == "all" { ui.teamTab[pid] = nil } else {
                guard let t = ws.team(forKey: rest) else { return "error unknown team" }
                ui.teamTab[pid] = t.id
            }
        case "visible":
            return app.sections.flatMap(\.issues).map { ws.identifier($0) }.joined(separator: ",")
        case "milestones":
            guard case .project(let pid) = app.destination else { return "error no project open" }
            let focus = ws.focusMilestone(of: pid)?.id
            return ws.milestones(of: pid).map { m in
                let (d, t) = ws.milestoneProgress(m.id)
                return "\(m.name) \(ws.milestonePercent(m.id))% (\(d)/\(t))\(m.id == focus ? " focus" : "")\(m.targetDate.map { " " + $0 } ?? "")"
            }.joined(separator: " | ")
        case "ms-move":
            guard f.count == 2, let m = milestone(f[0]), let i = Int(f[1]) else { return "error usage: proj ms-move <milestone>|<index>" }
            ws.moveMilestone(m.id, to: i)
        case "ms-reorder":
            guard f.count == 2, let m = milestone(f[0]), let t = milestone(f[1]) else { return "error usage: proj ms-reorder <milestone>|<before milestone>" }
            guard ProjectMilestones.reorderDrop(ws, items: ["tangent-milestone:" + m.id], onto: t.id, projectId: m.projectId) else { return "error drop refused" }
            return ws.milestones(of: m.projectId).map(\.name).joined(separator: ", ")
        case "ms-rename":
            guard f.count == 2, let m = milestone(f[0]), !f[1].isEmpty else { return "error usage: proj ms-rename <milestone>|<new name>" }
            ws.updateMilestone(m.id, ["name": .string(f[1])])
        case "ms-delete":
            guard let m = milestone(rest) else { return "error unknown milestone" }
            ws.deleteMilestone(m.id)
        case "ms-date":
            guard f.count == 2, let m = milestone(f[0]) else { return "error unknown milestone" }
            ws.updateMilestone(m.id, ["target_date": f[1] == "-" ? .null : .string(f[1])])
        case "ms-date-open":
            ui.editingMilestoneDate = f[0] == "-" ? nil : milestone(f[0])?.id
        case "ms-copy-link":
            guard let m = milestone(rest) else { return "error unknown milestone" }
            app.copy(ws.milestoneLink(m.id))
            return "copied \(app.lastCopied ?? "")"
        case "open-link":
            guard let url = URL(string: rest) else { return "error bad url" }
            app.handle(url)
            let pid: String? = if case .project(let id) = app.destination { id } else { nil }
            let ms = app.viewFilter.conditions.first { $0.field == .milestone }?.values.compactMap { $0.flatMap { ws.milestones[$0]?.name } } ?? []
            try? await Task.sleep(for: .milliseconds(150))
            return "project=\(pid.flatMap { ws.projects[$0]?.name } ?? "-") tab=\(app.projectTab.rawValue) milestone=\(ms.joined(separator: ","))"
        case "ms-convert":
            guard let m = milestone(rest), let id = ws.convertMilestoneToProject(m.id) else { return "error unknown milestone" }
            app.go(.project(id)); app.projectTab = .overview
            try? await Task.sleep(for: .milliseconds(120))
            return ws.projects[id].map(info) ?? "ok"
        case "ms-drop":
            guard f.count == 2, let m = milestone(f[1]) else { return "error usage: proj ms-drop <ID,ID>|<milestone>" }
            let ids = f[0].split(separator: ",").compactMap { issue(String($0)) }
            guard ProjectMilestoneRail.drop(ws, items: ["tangent-issues:" + ids.joined(separator: ",")], onto: m.id) else { return "error drop refused" }
        case "suggestions":
            guard let d = app.newIssue, let pid = d.projectId else { return "error no project issue being composed" }
            return ws.suggestedMilestones(projectId: pid, title: d.title).prefix(3).map(\.name).joined(separator: ", ")
        case "suggest-pick":
            guard let d = app.newIssue, let pid = d.projectId,
                  let m = ws.suggestedMilestones(projectId: pid, title: d.title).first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error not suggested" }
            app.newIssue?.milestoneId = m.id
        default:
            return "error unknown proj command '\(sub)'"
        }
        return "ok"
    }
}
#endif
