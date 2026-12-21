#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Initiatives and discussion threads, driven through the same calls the pages, menus and sheets
/// make (InitiativeViews.swift, DiscussionViews.swift). `<n>` is an update's place on the Updates
/// tab or a thread's place in a feed, newest update first and oldest thread first, from 1.
/// One verb, `init <sub> <args>`:
///
///     init settings                                the workspace switch as the app last read it
///     init enable on|off                           the settings menu's "Turn on initiatives" (admins)
///     init anyone on|off                           the settings menu's "Anyone can post updates" (admins)
///     init overview [active|planned|completed]     the Initiatives page on that list; prints every list
///     init select <name>|<name> or none         select initiative rows for export
///     init list                                    each initiative: identifier, status, priority, owner, lead team, target, health, projects
///     init sheet <name>|<description>[|<parent>]   "New initiative" with the sheet filled in (not created)
///     init sheet-owner <person or none>            the open sheet's owner chip ("none": No owner)
///     init submit                                  the open sheet's "Create initiative"
///     init windowshot <out.png>                    draw the open sheet or popover window into a PNG
///     init open <name>[|overview|updates]          an initiative's page on a tab
///     init set <name>|<field>|<value>              a property chip: status, priority (0-4), owner (name), team (key),
///                                                  target (YYYY-MM-DD[,month|quarter|half|year]), parent (name), name, description
///     init add <name>|<project>                    "Add project"
///     init remove <name>|<project>                 a project row's "Remove from initiative"
///     init post <name>|<health>|<markdown>         the Updates tab's composer
///     init edit <name>|<n>|<health>|<markdown>     "Edit update", Save
///     init delete <name>|<n>                       "Delete update"
///     init archive|trash|restore <name>         move an initiative in or out of the team archive
///     init updates <name>                          each update: health, author, body, comments, reactions
///     init comment <name>|<n>|<markdown>           the update card's comment box
///     init react <name>|<n>|<emoji>                a reaction on an update (toggles)
///     init health <name>                           click the list's health cell: what the popover shows
///     init thread project|initiative <name>|<markdown>   "Leave a comment…" in the activity feed
///     init reply project|initiative <name>|<n>|<markdown> "Leave a reply…" on thread n
///     init resolve project|initiative <name>|<n>   Resolve / Reopen on thread n (toggles)
///     init threads project|initiative <name>       each thread: author, body, replies, resolved
///     init activity <name>                         the history lines between update cards
///     init inbox                                   the inbox, opening my newest initiative alert (a row click); prints them all
extension Automation {
    func initiativesVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "init" else { return nil }
        let ws = app.workspace
        let ui = InitiativeUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: init <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")

        func initiative(_ name: String) -> Initiative? {
            ws.initiatives.values.first { $0.name.lowercased() == name.lowercased() || $0.identifier?.lowercased() == name.lowercased() }
        }
        func project(_ name: String) -> Project? { ws.projects.values.first { $0.name.lowercased() == name.lowercased() } }
        func user(_ name: String) -> User? { ws.users.values.first { $0.name.lowercased() == name.lowercased() || $0.email?.lowercased() == name.lowercased() } }
        func name(_ id: String?) -> String { id.flatMap { ws.users[$0]?.name } ?? "-" }
        func update(_ i: Initiative, _ n: String) -> InitiativeUpdate? {
            guard let k = Int(n), k >= 1 else { return nil }
            let all = ws.initiativeUpdates(for: i.id)
            return all.indices.contains(k - 1) ? all[k - 1] : nil
        }
        func health(_ s: String) -> ProjectHealth? { ProjectHealth(rawValue: s) ?? ProjectHealth.allCases.first { $0.title.lowercased() == s.lowercased() } }
        func line(_ i: Initiative) -> String {
            let projects = ws.projects(inInitiative: i.id).map(\.name).joined(separator: ", ")
            return "\(i.identifier ?? "-") \(i.name) status=\(i.status.rawValue) priority=\(i.priority.title) owner=\(name(i.ownerId)) "
                + "team=\(i.leadTeamId.flatMap { ws.teams[$0]?.key } ?? "-") target=\(FuzzyDateChip.text(i.targetDate, i.targetResolution) ?? "-") "
                + "health=\(ProjectHealthState(initiative: i).short) parent=\(i.parentId.flatMap { ws.initiatives[$0]?.name } ?? "-") projects=[\(projects)]"
        }
        func describe(_ u: InitiativeUpdate) -> String {
            let g = ws.reactionGroups(on: .initiativeUpdate(u.id)).map { "\($0.emoji)\($0.count)" }.joined(separator: " ")
            let comments = ws.initiativeUpdateComments(u.id).map { c in ([c] + ws.replies(to: c.id)).map { "\(name($0.userId)): \($0.body)" }.joined(separator: " / ") }
            return "\(u.health.rawValue) by \(name(u.userId))\(u.editedAt == nil ? "" : " (edited)") body=\(u.body.replacingOccurrences(of: "\n", with: "⏎")) "
                + "comments=[\(comments.joined(separator: " | "))] reactions=\(g.isEmpty ? "-" : g)"
        }
        func target(_ kind: String, _ n: String) -> Workspace.DiscussionTarget? {
            switch kind {
            case "project": project(n).map { .project($0.id) }
            case "initiative": initiative(n).map { .initiative($0.id) }
            default: nil
            }
        }
        func settle() async { try? await Task.sleep(for: .milliseconds(200)) }

        switch sub {
        case "archive", "trash":
            guard let i = initiative(rest) else { return "error unknown initiative" }
            if sub == "archive" { ws.archiveInitiative(i.id) } else { ws.deleteInitiative(i.id) }
            ui.selection.remove(i.id)
            return "\(sub) \(rest) active=\(ws.initiatives[i.id] != nil)"
        case "restore":
            guard let i = ws.inactiveInitiatives.values.first(where: { $0.name == rest }) else { return "error unknown inactive initiative" }
            ws.restoreInitiative(i.id)
            return ws.initiatives[i.id].map(line) ?? "error failed restore"
        case "settings":
            await ui.refresh(app)
            return "enabled=\(ui.settings.enabled) updates_by_anyone=\(ui.settings.updatesByAnyone) sidebar=\(InitiativeUI.showsInSidebar(ws))"
        case "enable", "anyone":
            guard rest == "on" || rest == "off" else { return "error usage: init \(sub) on|off" }
            var s = ui.settings
            if sub == "enable" { s.enabled = rest == "on" } else { s.updatesByAnyone = rest == "on" }
            await ui.save(s, app)
            if let e = ui.lastError { return "error \(e)" }
            return "enabled=\(ui.settings.enabled) updates_by_anyone=\(ui.settings.updatesByAnyone)"
        case "select":
            if rest == "none" { ui.selection = []; return "ok" }
            let names = rest.components(separatedBy: "|")
            let picked = names.compactMap { initiative($0)?.id }
            guard picked.count == names.count else { return "error unknown initiative" }
            ui.selection = Set(picked)
            return "ok selected \(ui.selection.count)"
        case "overview":
            if let s = InitiativeSection(rawValue: rest.isEmpty ? ui.section.rawValue : rest) { ui.section = s } else { return "error unknown list" }
            app.go(.initiatives)
            await settle()
            return InitiativeSection.allCases.map { s in
                "\(s.title) \(ws.initiatives(in: s).count)\(s == ui.section ? " (shown)" : ""): " + ws.initiatives(in: s).map { "\($0.identifier ?? "-") \($0.name)" }.joined(separator: ", ")
            }.joined(separator: "\n")
        case "list":
            let all = InitiativeSection.allCases.flatMap { ws.initiatives(in: $0) }
            return all.isEmpty ? "none" : all.map(line).joined(separator: "\n")
        case "sheet":
            guard !f[0].isEmpty else { return "error usage: init sheet <name>|<description>[|<parent>]" }
            let parent = f.count > 2 ? initiative(f[2]) : nil
            if f.count > 2, parent == nil { return "error unknown parent" }
            app.go(.initiatives)
            ui.createParentId = parent?.id
            ui.creating = true
            for _ in 0..<20 where NewInitiativeSheet.current == nil { try? await Task.sleep(for: .milliseconds(100)) }
            guard let sheet = NewInitiativeSheet.current else { return "error the sheet did not open" }
            sheet.set(f[0], f.count > 1 ? f[1] : "", parent?.id)
            await settle()
            return "sheet open name=\(f[0]) parent=\(parent?.name ?? "-")"
        case "sheet-owner":
            // The owner chip's menu in the open sheet: a person, or "none" for No owner.
            guard let sheet = NewInitiativeSheet.current else { return "error no sheet open" }
            if rest.lowercased() == "none" { sheet.setOwner(nil) } else {
                guard let u = user(rest) else { return "error unknown person" }
                sheet.setOwner(u.id)
            }
            await settle()
            return "ok"
        case "submit":
            guard let sheet = NewInitiativeSheet.current else { return "error no sheet open" }
            let before = Set(ws.initiatives.keys)
            sheet.submit()
            await settle()
            guard let id = Set(ws.initiatives.keys).subtracting(before).first, let i = ws.initiatives[id] else { return "error nothing created" }
            try? await Task.sleep(for: .milliseconds(600))
            return line(ws.initiatives[id] ?? i) + " destination=\(app.title)"
        case "windowshot":
            guard !rest.isEmpty else { return "error usage: init windowshot <out.png>" }
            let main = NSApp.windows.filter { $0.isVisible && $0.level == .normal }.max { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }
            let extra = main?.attachedSheet ?? NSApp.windows.first { $0.isVisible && $0 !== main && String(describing: type(of: $0)).contains("Popover") }
            guard let win = extra, let view = win.contentView?.superview ?? win.contentView,
                  let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return "error no sheet or popover open" }
            view.cacheDisplay(in: view.bounds, to: rep)
            guard let png = rep.representation(using: .png, properties: [:]) else { return "error encode" }
            do { try png.write(to: URL(fileURLWithPath: (rest as NSString).expandingTildeInPath)) } catch { return "error \(error.localizedDescription)" }
            return "ok \(rep.pixelsWide)x\(rep.pixelsHigh) \(String(describing: type(of: win)))"
        case "open":
            guard let i = initiative(f[0]) else { return "error unknown initiative" }
            ui.tab = f.count > 1 ? (InitiativeTab(rawValue: f[1]) ?? .overview) : .overview
            ui.focusedUpdateId = nil
            app.go(.initiative(i.id))
            await settle()
            return line(i) + " tab=\(ui.tab.rawValue)"
        case "set":
            guard f.count >= 3, let i = initiative(f[0]) else { return "error usage: init set <name>|<field>|<value>" }
            let v = f[2...].joined(separator: "|")
            switch f[1] {
            case "status":
                guard let s = InitiativeStatus(rawValue: v) else { return "error status is proposed, planned, active, done or canceled" }
                ws.setInitiativeStatus(i.id, s)
            case "priority":
                guard let p = Int(v).flatMap(Priority.init(rawValue:)) else { return "error priority 0-4" }
                ws.setInitiativePriority(i.id, p)
            case "owner": ws.setInitiativeOwner(i.id, v == "none" ? nil : user(v)?.id)
            case "team": ws.setInitiativeLeadTeam(i.id, v == "none" ? nil : ws.team(forKey: v)?.id)
            case "target":
                let parts = v.split(separator: ",").map(String.init)
                if v == "none" { ws.setInitiativeTarget(i.id, day: nil) } else {
                    let r = parts.count > 1 ? (DateResolution(rawValue: parts[1]) ?? .day) : .day
                    ws.setInitiativeTarget(i.id, day: FuzzyDate.snap(parts[0], r, end: true), resolution: r)
                }
            case "parent":
                guard v == "none" || initiative(v) != nil else { return "error unknown parent" }
                ws.updateInitiative(i.id, ["parent_id": .from(v == "none" ? nil : initiative(v)?.id)])
            case "name": ws.updateInitiative(i.id, ["name": .string(v)])
            case "description": ws.updateInitiative(i.id, ["description": .string(v.replacingOccurrences(of: "\\n", with: "\n"))])
            default: return "error unknown field"
            }
            try? await Task.sleep(for: .milliseconds(500))
            return ws.initiatives[i.id].map(line) ?? "ok"
        case "add", "remove":
            guard f.count == 2, let i = initiative(f[0]), let p = project(f[1]) else { return "error usage: init \(sub) <initiative>|<project>" }
            if sub == "add" { guard ws.addProject(p.id, toInitiative: i.id) != nil else { return "error already in it" } } else { ws.removeProject(p.id, fromInitiative: i.id) }
            try? await Task.sleep(for: .milliseconds(400))
            return line(i)
        case "post":
            guard f.count >= 3, let i = initiative(f[0]), let h = health(f[1]) else { return "error usage: init post <name>|<health>|<markdown>" }
            guard ws.canPostUpdate(on: i.id, settings: ui.settings) else { return "error only the owner (\(name(i.ownerId))) posts updates here" }
            ws.postInitiativeUpdate(i.id, health: h, body: f[2...].joined(separator: "|").replacingOccurrences(of: "\\n", with: "\n"))
            try? await Task.sleep(for: .milliseconds(500))
            return "posted; updates=\(ws.initiativeUpdates(for: i.id).count) health=\(ws.initiatives[i.id]?.health?.rawValue ?? "-")"
        case "edit":
            guard f.count >= 4, let i = initiative(f[0]), let u = update(i, f[1]), let h = health(f[2]) else { return "error usage: init edit <name>|<n>|<health>|<markdown>" }
            guard ws.canEdit(u) else { return "error only the author can edit an update" }
            ws.editInitiativeUpdate(u.id, health: h, body: f[3...].joined(separator: "|"))
            await settle()
            return ws.initiativeUpdates[u.id].map(describe) ?? "ok"
        case "delete":
            guard f.count == 2, let i = initiative(f[0]), let u = update(i, f[1]) else { return "error usage: init delete <name>|<n>" }
            guard ws.canDelete(u) else { return "error only the author or an admin can delete an update" }
            ws.deleteInitiativeUpdate(u.id)
            await settle()
            return "deleted; updates=\(ws.initiativeUpdates(for: i.id).count)"
        case "updates":
            guard let i = initiative(rest) else { return "error unknown initiative" }
            let all = ws.initiativeUpdates(for: i.id)
            return all.isEmpty ? "none" : all.enumerated().map { "\($0.offset + 1). \(describe($0.element))" }.joined(separator: "\n")
        case "comment":
            guard f.count >= 3, let i = initiative(f[0]), let u = update(i, f[1]) else { return "error usage: init comment <name>|<n>|<markdown>" }
            guard ws.commentOnInitiativeUpdate(u.id, body: f[2...].joined(separator: "|")) != nil else { return "error empty comment" }
            await settle()
            return describe(u)
        case "react":
            guard f.count == 3, let i = initiative(f[0]), let u = update(i, f[1]) else { return "error usage: init react <name>|<n>|<emoji>" }
            ws.toggleReaction(f[2], on: .initiativeUpdate(u.id))
            await settle()
            return describe(u)
        case "health":
            guard let i = initiative(rest) else { return "error unknown initiative" }
            if app.destination != .initiatives { app.go(.initiatives) }
            ui.section = i.status.section
            ui.healthPeekId = i.id
            await settle()
            guard let u = ws.latestInitiativeUpdate(i.id) else { return "health=\(ProjectHealthState(initiative: i).short) popover: No updates yet" }
            return "health=\(ProjectHealthState(initiative: i).short) popover: \(u.health.title) by \(name(u.userId)): \(u.body)"
        case "thread":
            let kw = rest.split(separator: " ", maxSplits: 1).map(String.init)
            let g = kw.count > 1 ? kw[1].components(separatedBy: "|") : []
            guard kw.count == 2, g.count >= 2, let t = target(kw[0], g[0]) else { return "error usage: init thread project|initiative <name>|<markdown>" }
            guard ws.startThread(on: t, body: g[1...].joined(separator: "|")) != nil else { return "error empty" }
            await settle()
            return "threads=\(ws.threads(on: t).count)"
        case "reply", "resolve":
            let kw = rest.split(separator: " ", maxSplits: 1).map(String.init)
            let g = kw.count > 1 ? kw[1].components(separatedBy: "|") : []
            guard kw.count == 2, g.count >= 2, let t = target(kw[0], g[0]), let n = Int(g[1]) else { return "error usage: init \(sub) project|initiative <name>|<n>[|<markdown>]" }
            let all = ws.threads(on: t)
            guard all.indices.contains(n - 1) else { return "error no thread \(n)" }
            let root = all[n - 1]
            if sub == "reply" {
                guard g.count >= 3, ws.reply(to: root.id, body: g[2...].joined(separator: "|")) != nil else { return "error cannot reply" }
            } else {
                ws.setResolved(root.id, root.resolvedAt == nil)
            }
            try? await Task.sleep(for: .milliseconds(500))
            let c = ws.comments[root.id]
            return "replies=\(ws.replies(to: root.id).count) resolved=\(c?.resolvedAt != nil) by=\(name(c?.resolvedBy))"
        case "threads":
            let kw = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard kw.count == 2, let t = target(kw[0], kw[1]) else { return "error usage: init threads project|initiative <name>" }
            let all = ws.threads(on: t)
            return all.isEmpty ? "none" : all.enumerated().map { k, c in
                "\(k + 1). \(name(c.userId)): \(c.body) replies=\(ws.replies(to: c.id).map { "\(name($0.userId)): \($0.body)" }.joined(separator: " / ")) resolved=\(c.resolvedAt != nil ? "by " + name(c.resolvedBy) : "no")"
            }.joined(separator: "\n")
        case "activity":
            guard let i = initiative(rest) else { return "error unknown initiative" }
            do {
                let entries = try await app.sync.initiativeActivity(i.id)
                return entries.map { a in "\(name(a.actorId)) \(ws.describe(a) ?? a.kind)" }.joined(separator: "\n")
            } catch { return "error \(error.localizedDescription)" }
        case "inbox":
            let mine = ws.notifications.values.filter { $0.initiativeId != nil && $0.deletedAt == nil }.sorted { $0.createdAt > $1.createdAt }
            app.go(.inbox)
            if let n = mine.first { app.openNotification(n.id) }
            await settle()
            return mine.isEmpty ? "none" : mine.map { "\($0.kind.rawValue): \(ws.alertText($0).title) / \($0.sentence(in: ws))" }.joined(separator: "\n")
        default:
            return "error unknown init command '\(sub)'"
        }
    }
}
#endif
