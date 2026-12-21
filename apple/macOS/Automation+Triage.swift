#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Automation verbs for triage duty (DIR-172), through the same Workspace calls as
/// Team settings › Triage duty.
///
///     triage-duty <KEY>                         who is on duty and the on-call schedule
///     triage-duty <KEY>|owners|<email,email>    set who is on duty (empty clears it)
///     triage-duty <KEY>|schedule|<name>         set the on-call schedule (empty clears it)
///
/// The triage queue (TRI-01..07, TRI-15, NAV-08), through the same calls as the app:
///
///     triage <KEY>                           enabled, require-priority, waiting and snoozed issues
///     triage <KEY>|on|off|require-on|require-off   Team settings › Triage
///     team-pages <KEY>                       the team's pages as the sidebar lists them
///     triage-dialog accept|decline <ID>      open the comment dialog (as 1 or 2 does)
///     triage-comment <text>                  type into the open dialog
///     triage-confirm                         press its Accept / Decline button
///     triage-accept <ID>[|comment]   triage-decline <ID>[|comment]
///     triage-merge <ID>|<CANONICAL ID>       triage-snooze <ID>|<hours>   triage-unsnooze <ID>
///     show-snoozed on|off   show-triage on|off   (view options)   triage-scroll (team settings)
extension Automation {
    func triageVerb(_ command: String, _ arg: String) async -> String? {
        if command != "triage-duty" { return await triageQueueVerb(command, arg) }
        let ws = app.workspace
        let f = arg.split(separator: "|", omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }
        guard let key = f.first, let team = ws.team(forKey: key) else { return "error usage: triage-duty <KEY>[|owners|<emails>|schedule|<name>]" }
        if f.count >= 3 {
            switch f[1] {
            case "owners":
                let emails = f[2].split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces).lowercased() }.filter { !$0.isEmpty }
                let people = ws.triageCandidates(team.id)
                var ids: [String] = []
                for e in emails {
                    guard let u = people.first(where: { $0.email?.lowercased() == e }) else { return "error \(e) is not an active member of \(team.key)" }
                    ids.append(u.id)
                }
                ws.setTriageOwners(team: team.id, ids)
            case "schedule":
                ws.setTriageSchedule(team: team.id, f[2])
            default:
                return "error usage: triage-duty <KEY>|owners|<emails> or |schedule|<name>"
            }
            try? await Task.sleep(for: .milliseconds(400))
        }
        let t = ws.teams[team.id]
        return "ok owners=\(ws.triageOwners(team.id).map(\.name).joined(separator: ",")) schedule=\(t?.triageSchedule ?? "-")"
    }

    private func findIssue(_ ident: String) -> String? {
        let ws = app.workspace
        let t = ident.trimmingCharacters(in: .whitespaces).lowercased()
        return ws.issues.values.first { ws.identifier($0).lowercased() == t }?.id
    }

    private func triageQueueVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let f = arg.split(separator: "|", maxSplits: 1, omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }
        let settle = { try? await Task.sleep(for: .milliseconds(500)) }
        switch command {
        case "triage":
            guard let team = ws.team(forKey: f[0]) else { return "error usage: triage <KEY>[|on|off|require-on|require-off]" }
            if f.count > 1 {
                switch f[1] {
                case "on": ws.setTriageEnabled(team: team.id, true)
                case "off": ws.setTriageEnabled(team: team.id, false)
                case "require-on": ws.setTriageRequiresPriority(team: team.id, true)
                case "require-off": ws.setTriageRequiresPriority(team: team.id, false)
                default: return "error usage: triage <KEY>|on|off|require-on|require-off"
                }
                await settle()
            }
            let t = ws.teams[team.id]
            let queue = ws.issues.values.filter { $0.teamId == team.id && ws.isInTriage($0) }.sorted { ($0.number ?? 0) < ($1.number ?? 0) }
            let waiting = queue.filter { !ws.isSnoozed($0) }.map(ws.identifier)
            let snoozed = queue.filter { ws.isSnoozed($0) }.map(ws.identifier)
            return "ok enabled=\(ws.triageEnabled(team.id)) require-priority=\(t?.triageRequirePriority ?? false) state=\(ws.triageState(team: team.id)?.name ?? "-") waiting=\(waiting.joined(separator: ",")) snoozed=\(snoozed.joined(separator: ","))"
        case "team-pages":
            guard let team = ws.team(forKey: arg) else { return "error unknown team" }
            var pages: [String] = []
            if ws.triageEnabled(team.id) { pages.append("Triage") }
            pages.append("Issues")
            if team.cyclesEnabled { pages.append("Cycles") }
            pages += ["Projects", "Views"]
            return "ok " + pages.joined(separator: ",")
        case "triage-dialog":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let kind = TriageUI.Kind(rawValue: p[0]), let id = findIssue(p[1]) else { return "error usage: triage-dialog accept|decline <ID>" }
            TriageUI.shared.open(kind, [id])
            await settle()
            return "ok"
        case "triage-comment":
            guard TriageUI.shared.dialog != nil else { return "error no triage dialog open" }
            TriageUI.shared.comment = arg
            return "ok"
        case "triage-confirm":
            guard let d = TriageUI.shared.dialog else { return "error no triage dialog open" }
            let comment = TriageUI.shared.comment
            switch d.kind {
            case .accept: if let e = app.acceptTriage(d.ids, comment: comment) { return "error \(e)" }
            case .decline: app.declineTriage(d.ids, comment: comment)
            }
            TriageUI.shared.dialog = nil
            await settle()
            return "ok"
        case "triage-accept", "triage-decline":
            guard let id = findIssue(f[0]) else { return "error unknown issue" }
            let comment = f.count > 1 ? f[1] : ""
            if command == "triage-accept" {
                if let e = app.acceptTriage([id], comment: comment) { return "error \(e)" }
            } else {
                app.declineTriage([id], comment: comment)
            }
            await settle()
            return "ok \(ws.issues[id].flatMap { ws.states[$0.stateId]?.name } ?? "-")"
        case "triage-merge":
            guard f.count == 2, let id = findIssue(f[0]), let canon = findIssue(f[1]) else { return "error usage: triage-merge <ID>|<CANONICAL ID>" }
            app.mergeTriage(id, into: canon)
            await settle()
            return "ok \(ws.issues[id].flatMap { ws.states[$0.stateId]?.name } ?? "-") attachments-on-canonical=\(ws.attachments(for: canon).count)"
        case "triage-snooze":
            guard f.count == 2, let id = findIssue(f[0]), let hours = Double(f[1]) else { return "error usage: triage-snooze <ID>|<hours>" }
            app.snoozeTriage([id], until: Date().addingTimeInterval(hours * 3600))
            await settle()
            return "ok snoozed=\(ws.issues[id].map { ws.isSnoozed($0) } ?? false)"
        case "triage-unsnooze":
            guard let id = findIssue(arg) else { return "error unknown issue" }
            ws.unsnooze([id])
            await settle()
            return "ok"
        case "selfshot":
            // The app draws its own main window into a PNG: no Screen Recording permission, no
            // input, works while covered or with the screen locked (where `tools/tangentctl shot` fails).
            guard arg.hasPrefix("/"), let win = NSApp.windows.filter({ $0.isVisible }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }),
                  let view = win.contentView?.superview ?? win.contentView,
                  let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return "error usage: selfshot /absolute/path.png" }
            view.cacheDisplay(in: view.bounds, to: rep)
            guard let png = rep.representation(using: .png, properties: [:]) else { return "error could not encode" }
            do { try png.write(to: URL(fileURLWithPath: arg)) } catch { return "error \(error.localizedDescription)" }
            return "ok \(Int(rep.size.width))x\(Int(rep.size.height))"
        case "triage-scroll":
            // Team settings: bring the Triage section into view.
            app.settingsScrollTarget = "triage"
            await settle()
            return "ok"
        case "show-snoozed", "show-triage":
            let on = arg == "on"
            if command == "show-snoozed" { app.display.showSnoozed = on } else { app.display.showTriage = on }
            return "ok"
        default:
            return nil
        }
    }
}
#endif
