#if DEBUG
import Foundation
import TangentKit

/// Project updates, following a project, reminder schedules, the latest-update filter and
/// sharing, driven through the same calls the Updates tab and the project list make. `<n>` is an
/// update's place on the tab, newest first, from 1. One verb, `upd <sub> <args>`:
///
///     upd open <project>[|<n>]                    the project's Updates tab (scrolled to update n)
///     upd post <project>|<health>|<markdown>      the composer's "Post update" (health: on_track, at_risk, off_track)
///     upd post-editor <project>|<health>          post what the composer's editor ("project-update") holds
///     upd edit <project>|<n>|<health>|<markdown>  "Edit update" then Save (only the author)
///     upd delete <project>|<n>                    "Delete update" (author or admin)
///     upd list <project>                          each update: health, author, edited, summary, comments, reactions
///     upd comment <project>|<n>|<markdown>        the card's comment box
///     upd reply <project>|<n>|<markdown>          "Leave a reply…" on the update's first thread
///     upd react <project>|<n>|<emoji>             a reaction capsule or the picker (toggles)
///     upd follow <project>                        the Follow button (toggles); prints followers
///     upd schedule <project>|default|never|<weeks>[,<day>,<hour>]   the reminders menu
///     upd workspace <weeks>,<day>,<hour>          the admin sheet "Workspace reminders…"
///     upd health                                  every project's health as the list shows it
///     upd filter <title>|since:<YYYY-MM-DD>|before:<YYYY-MM-DD>|none   list options › Latest update
///     upd filter mode:<within|notWithin|since|before|never>   the chip's operator menu
///     upd filter days:<n> | day:<YYYY-MM-DD>      the chip's span menu / date picker
///     upd copy-link <project>|<n>                 "Copy link" (automated runs never touch the clipboard)
///     upd copy-md <project>|<n>                   "Copy as Markdown"
///     upd init-copy-link <initiative>|<n>         "Copy link" on an initiative update
///     upd init-copy-md <initiative>|<n>           "Copy as Markdown" on an initiative update
///     upd open-link <tangent://…-update/<id>>     open a copied link (`AppModel.handle`)
///     upd pasteboard                              which pasteboard copies go to, and what it holds
///     upd activity <project>                      the history lines the tab shows between cards
///     upd inbox                                   project alerts in the inbox, as sentences
extension Automation {
    func updatesVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "upd" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: upd <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")

        func project(_ name: String) -> Project? {
            ws.projects.values.first { $0.name.lowercased() == name.lowercased() }
        }
        func update(_ p: Project, _ n: String) -> ProjectUpdate? {
            guard let i = Int(n), i >= 1 else { return nil }
            let all = ws.updates(for: p.id)
            return all.indices.contains(i - 1) ? all[i - 1] : nil
        }
        func health(_ s: String) -> ProjectHealth? {
            ProjectHealth(rawValue: s) ?? ProjectHealth.allCases.first { $0.title.lowercased() == s.lowercased() }
        }
        func name(_ id: String?) -> String { id.flatMap { ws.users[$0]?.name } ?? "-" }
        func reactions(_ t: ReactionTarget) -> String {
            let g = ws.reactionGroups(on: t)
            return g.isEmpty ? "-" : g.map { "\($0.emoji)\($0.count)\($0.mine ? "*" : "")" }.joined(separator: " ")
        }
        func describe(_ u: ProjectUpdate) -> String {
            let lines = u.summary.lines { ws.users[$0]?.name ?? "a former member" }
            let threads = ws.updateComments(u.id).map { c in
                ([c] + ws.replies(to: c.id)).map { "\(name($0.userId)): \($0.body)" }.joined(separator: " / ")
            }
            return "\(u.health.rawValue) by \(name(u.userId))\(u.editedAt == nil ? "" : " (edited)") body=\(u.body.replacingOccurrences(of: "\n", with: "⏎")) "
                + "summary=[\(lines.joined(separator: "; "))] comments=\(ws.updateCommentCount(u.id)) threads=[\(threads.joined(separator: " | "))] "
                + "reactions=\(reactions(.projectUpdate(u.id)))"
        }
        func settle() async { try? await Task.sleep(for: .milliseconds(150)) }
        func pasteboardState() -> String {
            guard let r = app.pasteboard as? RecordingPasteboard else { return "pasteboard=system" }
            return "pasteboard=recording(\(r.strings.count)) lastCopied=\(app.lastCopied == r.last ? "same" : "differs")"
        }

        switch sub {
        case "open":
            guard let p = project(f[0]) else { return "error unknown project" }
            let u = f.count > 1 ? update(p, f[1]) : nil
            app.openUpdate(p.id, u?.id)
            await settle()
            return "project=\(p.name) tab=\(app.projectTab.rawValue) health=\(ProjectHealthState(p).title) focused=\(u.map { _ in f[1] } ?? "-")"
        case "post":
            guard f.count >= 3, let p = project(f[0]), let h = health(f[1]) else { return "error usage: upd post <project>|<health>|<markdown>" }
            guard ws.postUpdate(projectId: p.id, health: h, body: f[2...].joined(separator: "|").replacingOccurrences(of: "\\n", with: "\n")) != nil else { return "error cannot post" }
            await settle()
            return "posted; updates=\(ws.updates(for: p.id).count)"
        case "post-editor":
            guard f.count == 2, let p = project(f[0]), let h = health(f[1]) else { return "error usage: upd post-editor <project>|<health>" }
            guard let text = MarkdownEditorController.named("project-update")?.text.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty else { return "error the composer is empty" }
            ws.postUpdate(projectId: p.id, health: h, body: text)
            await settle()
            return "posted \(text.replacingOccurrences(of: "\n", with: "⏎"))"
        case "edit":
            guard f.count >= 4, let p = project(f[0]), let u = update(p, f[1]), let h = health(f[2]) else { return "error usage: upd edit <project>|<n>|<health>|<markdown>" }
            guard ws.canEdit(u) else { return "error only the author can edit an update" }
            ws.editUpdate(u.id, health: h, body: f[3...].joined(separator: "|"))
            await settle()
            return ws.projectUpdates[u.id].map(describe) ?? "ok"
        case "delete":
            guard f.count == 2, let p = project(f[0]), let u = update(p, f[1]) else { return "error usage: upd delete <project>|<n>" }
            guard ws.canDelete(u) else { return "error only the author or an admin can delete an update" }
            ws.deleteUpdate(u.id)
            await settle()
            return "deleted; updates=\(ws.updates(for: p.id).count)"
        case "list":
            guard let p = project(rest) else { return "error unknown project" }
            let all = ws.updates(for: p.id)
            return all.isEmpty ? "none" : all.enumerated().map { "\($0.offset + 1). \(describe($0.element))" }.joined(separator: "\n")
        case "comment":
            guard f.count >= 3, let p = project(f[0]), let u = update(p, f[1]) else { return "error usage: upd comment <project>|<n>|<markdown>" }
            guard ws.commentOnUpdate(u.id, body: f[2...].joined(separator: "|")) != nil else { return "error empty comment" }
            await settle()
            return "comments=\(ws.updateCommentCount(u.id))"
        case "reply":
            guard f.count >= 3, let p = project(f[0]), let u = update(p, f[1]) else { return "error usage: upd reply <project>|<n>|<markdown>" }
            guard let root = ws.updateComments(u.id).first else { return "error no thread on that update" }
            guard ws.reply(to: root.id, body: f[2...].joined(separator: "|")) != nil else { return "error cannot reply" }
            await settle()
            let r = ws.replies(to: root.id).last
            return "replies=\(ws.replies(to: root.id).count) target=\(r?.projectUpdateId == u.id ? "update" : "other")"
        case "react":
            guard f.count == 3, let p = project(f[0]), let u = update(p, f[1]) else { return "error usage: upd react <project>|<n>|<emoji>" }
            ws.toggleReaction(f[2], on: .projectUpdate(u.id))
            await settle()
            return reactions(.projectUpdate(u.id))
        case "follow":
            guard let p = project(rest) else { return "error unknown project" }
            ws.toggleFollow(project: p.id)
            await settle()
            return "following=\(ws.follows(project: p.id)) followers=\(ws.followers(of: p.id).map(\.name).joined(separator: ","))"
        case "schedule":
            guard f.count == 2, let p = project(f[0]) else { return "error usage: upd schedule <project>|default|never|<weeks>[,<day>,<hour>]" }
            switch f[1] {
            case "default": ws.setUpdateSchedule(p.id, nil)
            case "never": ws.setUpdateSchedule(p.id, .never)
            default:
                let n = f[1].split(separator: ",").compactMap { Int($0) }
                guard let weeks = n.first else { return "error bad schedule" }
                ws.setUpdateSchedule(p.id, UpdateSchedule(weeks: weeks, day: n.count > 1 ? n[1] : 5, hour: n.count > 2 ? n[2] : 9))
            }
            await settle()
            return "schedule=\(ws.projects[p.id]?.updateSchedule?.title ?? "workspace default")"
        case "workspace":
            let n = rest.split(separator: ",").compactMap { Int($0) }
            guard n.count == 3 else { return "error usage: upd workspace <weeks>,<day>,<hour>" }
            do {
                let s = try await app.sync.setUpdateReminders(UpdateSchedule(weeks: n[0], day: n[1], hour: n[2]))
                return "workspace=\(s.title)"
            } catch { return "error \(error.localizedDescription)" }
        case "health":
            return ws.sortedProjects.map { "\($0.name): \(ProjectHealthState($0).title)" }.joined(separator: "\n")
        case "filter":
            let ui = app.projectUI
            if rest == "none" { ui.latestUpdate = nil }
            else if rest.hasPrefix("mode:") {
                guard let m = LatestUpdateFilter.Mode(rawValue: String(rest.dropFirst(5))) else { return "error modes: \(LatestUpdateFilter.Mode.allCases.map(\.rawValue).joined(separator: ", "))" }
                ui.setLatestUpdate(mode: m)
            }
            else if rest.hasPrefix("days:") {
                guard let d = Int(rest.dropFirst(5)), ui.latestUpdate?.mode.isRelative == true else { return "error days:<n> needs a relative filter" }
                ui.setLatestUpdate(days: d)
            }
            else if rest.hasPrefix("day:") {
                guard let date = LatestUpdateFilter.date(of: String(rest.dropFirst(4))), ui.latestUpdate?.mode.isAbsolute == true else { return "error day:<YYYY-MM-DD> needs an absolute filter" }
                ui.setLatestUpdate(date: date)  // what the chip's date picker calls
            }
            else if rest.hasPrefix("since:") { ui.latestUpdate = .since(String(rest.dropFirst(6))) }
            else if rest.hasPrefix("before:") { ui.latestUpdate = .before(String(rest.dropFirst(7))) }
            else if let pick = LatestUpdateFilter.presets.first(where: { $0.title.lowercased() == rest.lowercased() }) { ui.latestUpdate = pick }
            else { return "error no filter '\(rest)'; presets: \(LatestUpdateFilter.presets.map(\.title).joined(separator: ", "))" }
            await settle()
            let teamId: String? = if case .projects(let t) = app.destination { t } else { nil }
            let all = teamId.map { ws.projects(team: $0) } ?? ws.sortedProjects
            let chip = ui.latestUpdate.map { "Latest update · \($0.mode.title)\($0.valueTitle.isEmpty ? "" : " · " + $0.valueTitle)" } ?? "-"
            return "filter=\(ui.latestUpdate?.title ?? "any") chip=[\(chip)] shown=\(ui.filtered(all, in: ws).map(\.name).joined(separator: ","))"
        case "copy-link", "copy-md":
            guard f.count == 2, let p = project(f[0]), let u = update(p, f[1]) else { return "error usage: upd \(sub) <project>|<n>" }
            // The card menu's own action (UpdateShareItems).
            guard let text = app.copyUpdate(.project(u.id), markdown: sub == "copy-md") else { return "error nothing copied" }
            return "copied \(text.replacingOccurrences(of: "\n", with: "⏎")) \(pasteboardState())"
        case "init-copy-link", "init-copy-md":
            guard f.count == 2, let i = ws.initiatives.values.first(where: { $0.name.lowercased() == f[0].lowercased() }),
                  let n = Int(f[1]), n >= 1, ws.initiativeUpdates(for: i.id).indices.contains(n - 1) else { return "error usage: upd \(sub) <initiative>|<n>" }
            let u = ws.initiativeUpdates(for: i.id)[n - 1]
            guard let text = app.copyUpdate(.initiative(u.id), markdown: sub == "init-copy-md") else { return "error nothing copied" }
            return "copied \(text.replacingOccurrences(of: "\n", with: "⏎")) \(pasteboardState())"
        case "open-link":
            guard let url = URL(string: rest) else { return "error bad link" }
            guard let ref = ws.updateRef(link: url) else { return "error no such update" }
            app.handle(url)
            await settle()
            switch ref {
            case .project: return "project=\(app.projectTab.rawValue) focused=\(app.focusedUpdateId ?? "-")"
            case .initiative: return "initiative tab=\(InitiativeUI.shared.tab) focused=\(InitiativeUI.shared.focusedUpdateId ?? "-")"
            }
        case "pasteboard":
            return pasteboardState()
        case "activity":
            guard let p = project(rest) else { return "error unknown project" }
            do {
                let entries = try await app.sync.projectActivity(p.id)
                return entries.compactMap { a in ws.describe(a).map { "\(name(a.actorId)) \($0)" } }.joined(separator: "\n")
            } catch { return "error \(error.localizedDescription)" }
        case "inbox":
            let mine = ws.notifications.values.filter { $0.projectId != nil }.sorted { $0.createdAt < $1.createdAt }
            return mine.isEmpty ? "none" : mine.map { "\($0.kind.rawValue): \($0.sentence(in: ws))" }.joined(separator: "\n")
        default:
            return "error unknown upd command '\(sub)'"
        }
    }
}
#endif
