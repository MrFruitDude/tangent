#if DEBUG
import Foundation
import TangentKit

/// Issue lifecycle verbs (`LifecycleViews.swift`, `Workspace+Lifecycle.swift`):
///
///     trash <ID[,ID…]>                 delete (to the trash), as the Delete action does
///     restore <ID>                     take a trashed issue back out
///     purge <ID>                       delete a trashed issue permanently
///     undo                             ⌘Z: take back the last delete, move, archive or edit
///     move-team <ID[,ID…]>|<KEY>       move issues to another team (⌘⇧M picks the same way)
///     archive-issue / unarchive-issue <ID[,ID…]>
///     archive-page <KEY>[|issues|cycles|projects|initiatives|deleted]
///     archive-docs <KEY>   restore-doc <KEY>|<title>    team document recovery
///     archive-title <ID>|<title>                        try an edit through the regular outbox
///     unarchive-project <name>         the Archive page's (and banner's) Restore on an archived project
///     auto-close <KEY>|<months>[|<status name>]   auto-archive <KEY>|<months>
///     make-recurring <ID>[|<every>|<unit>]        open the Make recurring dialog (filled in)
///     recurring-new <KEY>                         open it for a new series in a team
///     composer-repeat <every>|<unit>|off          the composer's Repeat chip
///     recurring-title <text>   recurring-due <days>|off   recurring-save
///     desc-history <ID>   desc-history-pick <n>   desc-history-restore
///     lifecycle-state                  JSON: trash, archive, undo stack, recurring, dialogs, toast
extension Automation {
    func lifecycleVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = LifecycleUI.shared
        func ids(_ list: String, trashed: Bool = false) -> [String] {
            list.split(separator: ",").compactMap { raw in
                let key = raw.trimmingCharacters(in: .whitespaces).lowercased()
                let pool = trashed ? Array(ws.trashedIssues.values) : Array(ws.issues.values)
                return pool.first { ws.identifier($0).lowercased() == key }?.id ?? (trashed ? nil : ws.issue(forKey: key)?.id)
            }
        }
        let f = arg.split(separator: "|", omittingEmptySubsequences: false).map { String($0).trimmingCharacters(in: .whitespaces) }
        switch command {
        case "trash":
            let t = ids(arg); guard !t.isEmpty else { return "error unknown issue" }
            app.trash(t)
        case "restore", "purge":
            let t = ids(arg, trashed: true); guard !t.isEmpty else { return "error no such issue in the trash" }
            if command == "restore" { ws.restoreIssues(t) } else { ws.deleteIssuesPermanently(t) }
        case "open-trashed":
            guard let id = ids(arg, trashed: true).first else { return "error no such issue in the trash" }
            app.open(id)
        case "undo":
            let title = ws.undoTitle
            return app.undoLastAction() ? "ok \(title ?? "")" : "nothing to undo"
        case "move-team":
            guard f.count == 2, let team = ws.team(forKey: f[1]) else { return "error usage: move-team <ID[,ID]>|<KEY>" }
            let t = ids(f[0]); guard !t.isEmpty else { return "error unknown issue" }
            app.moveToTeam(t, team.id)
        case "archive-issue", "unarchive-issue":
            let t = ids(arg); guard !t.isEmpty else { return "error unknown issue" }
            if command == "archive-issue" { app.archive(t) } else { ws.unarchiveIssues(t) }
        case "archive-probe":
            guard let issue = ws.issue(forKey: arg) else { return "error unknown issue" }
            let status = issue.isArchiveReference ? "reference" : issue.archivedAt == nil ? "active" : "loaded"
            let loaded = ws.issues.values.filter { $0.archivedAt != nil && !$0.isArchiveReference }.count
            return "\(ws.identifier(issue)) \(status) bytes=\(issue.description.utf8.count) loaded=\(loaded)"
        case "archive-title":
            guard f.count == 2, let id = ids(f[0]).first else { return "error missing issue or title" }
            ws.updateIssues([id], ["title": .string(f[1])])
            return "title=\(ws.issues[id]?.title ?? "-") pending=\(ws.isPending(Issue.entity, id))"
        case "archive-docs", "restore-doc":
            guard let team = ws.team(forKey: f[0]) else { return "error unknown team" }
            do {
                let pages = try await app.sync.deletedTeamPages(team: team.id)
                if command == "archive-docs" {
                    return "deleted documents: " + pages.map { "\($0.title) (\($0.pageCount) pages, \($0.daysLeft()) days)" }.joined(separator: ", ")
                }
                guard f.count == 2, let page = pages.first(where: { $0.title == f[1] }) else { return "error no deleted page" }
                let id = try await app.sync.restoreTeamPage(team: team.id, ticket: page.id)
                return "restored \(id)"
            } catch { return "error \(error.localizedDescription)" }
        case "archive-project-probe":
            guard let name = f.first, let p = ws.projects.values.first(where: { $0.name == name }) else { return "error unknown project" }
            app.go(.project(p.id))
            app.projectTab = .overview
            if f.count == 2 { ws.updateProject(p.id, ["name": .string(f[1])]) }
            return "name=\(ws.projects[p.id]?.name ?? "-") archived=\(p.archivedAt != nil) pending=\(ws.isPending(Project.entity, p.id))"
        case "unarchive-project":
            guard let p = ws.projects.values.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error unknown project" }
            guard p.archivedAt != nil else { return "error not archived" }
            ws.unarchiveProject(p.id)
        case "archive-page":
            guard let team = ws.team(forKey: f[0]) else { return "error unknown team" }
            let tab = f.count > 1 ? LifecycleUI.ArchiveTab(rawValue: f[1].lowercased()) : .issues
            guard let tab else { return "error tab: issues|cycles|projects|initiatives|deleted" }
            app.openArchive(team.id, tab: tab)
        case "auto-close":
            guard f.count >= 2, let team = ws.team(forKey: f[0]), let months = Int(f[1]) else { return "error usage: auto-close <KEY>|<months>[|<status>]" }
            var state: String?? = nil
            if f.count > 2 {
                guard let s = ws.teamStates(team.id).first(where: { $0.name.lowercased() == f[2].lowercased() }) else { return "error unknown status" }
                state = .some(s.id)
            }
            ws.setAutoClose(team: team.id, months: months, stateId: state)
        case "auto-archive":
            guard f.count == 2, let team = ws.team(forKey: f[0]), let months = Int(f[1]) else { return "error usage: auto-archive <KEY>|<months>" }
            ws.setAutoArchive(team: team.id, months: months)
        case "make-recurring":
            guard let id = ids(f[0]).first else { return "error unknown issue" }
            app.startRecurring(issueId: id)
            if f.count == 3, let every = Int(f[1]), let unit = RecurrenceUnit(rawValue: f[2]) {
                ui.recurring?.every = every
                ui.recurring?.unit = unit
                ui.recurring?.startsOn = Workspace.nextDate(after: Date(), every: every, unit: unit)
            }
        case "composer-repeat":
            // The composer's Repeat chip: "<every>|<unit>" or "off".
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            if arg == "off" { app.newIssue?.repeats = nil; return "ok" }
            guard f.count == 2, let every = Int(f[0]), let unit = RecurrenceUnit(rawValue: f[1]) else { return "error usage: composer-repeat <every>|<unit>|off" }
            app.newIssue?.repeats = ComposerRepeat(every: every, unit: unit)
        case "recurring-edit":
            guard let r = ws.recurringIssues.values.first(where: { $0.title.lowercased() == arg.lowercased() }) else { return "error unknown series" }
            app.editRecurring(r.id)
        case "recurring-every":
            guard ui.recurring != nil, f.count == 2, let n = Int(f[0]), let unit = RecurrenceUnit(rawValue: f[1]) else { return "error usage: recurring-every <n>|<unit>" }
            ui.recurring?.every = n
            ui.recurring?.unit = unit
        case "recurring-new":
            guard let team = ws.team(forKey: arg) else { return "error unknown team" }
            app.startRecurring(teamId: team.id)
        case "recurring-title":
            guard ui.recurring != nil else { return "error no recurring dialog" }
            ui.recurring?.title = arg
        case "recurring-due":
            guard ui.recurring != nil else { return "error no recurring dialog" }
            ui.recurring?.due = arg == "off" ? nil : Int(arg)
        case "recurring-save":
            guard let d = ui.recurring else { return "error no recurring dialog" }
            app.saveRecurring(d)
        case "desc-history":
            guard let id = ids(arg).first else { return "error unknown issue" }
            ui.openVersions(id)
        case "desc-history-pick":
            guard let n = Int(arg), ui.versions.indices.contains(n) else { return "error no version \(arg) (\(ui.versions.count) loaded)" }
            ui.versionIndex = n
        case "desc-history-restore":
            guard ui.versionsIssueId != nil, ui.versions.indices.contains(ui.versionIndex) else { return "error no version picked" }
            app.restorePickedVersion()
        case "lifecycle-state":
            func ident(_ i: Issue) -> String { ws.identifier(i) }
            let dict: [String: Any] = [
                "trash": ws.trashed(team: nil).map { "\(ident($0)) \($0.title)" },
                "archived": ws.issues.values.filter { $0.archivedAt != nil }.map { "\(ident($0)) \($0.title)" }.sorted(),
                "undo": ws.undoStack.map(\.title),
                "recurring": ws.recurring(team: nil).map { "\($0.title) · \($0.cadence) · next \($0.nextOn ?? "-")\($0.paused ? " · paused" : "")" },
                "versions": ui.versions.map { "\($0.current ? "*" : "")\($0.description.prefix(40))" },
                "versionIndex": ui.versionIndex,
                "dialogs": [ui.versionsIssueId != nil ? "description-history" : nil, ui.recurring != nil ? "recurring" : nil].compactMap { $0 },
                "toast": ui.toast ?? NSNull(),
                "archiveTab": ui.archiveTab.rawValue,
            ]
            let data = (try? JSONSerialization.data(withJSONObject: dict, options: [.sortedKeys])) ?? Data()
            return String(decoding: data, as: UTF8.self)
        default:
            return nil
        }
        return "ok"
    }
}
#endif
