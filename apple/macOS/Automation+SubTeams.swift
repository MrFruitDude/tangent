import Foundation
import TangentKit

/// Automation verbs for sub-teams (`SubTeamViews.swift`, `SubTeams.swift`). They set the same
/// screen state and call the same workspace methods as Team settings › Team hierarchy, the New
/// team sheet and the sidebar. Writes wait briefly for the server and answer
/// `refused-by-server <reason>` when it refused them.
///
///   team-tree                                 "Your teams" as the sidebar nests them: depth|KEY|path
///   team-create-sub <KEY>|<name>|<PARENT>|workflow=on|off   the New team sheet with a parent picked
///   team-hierarchy <KEY>                      open Team settings › Team hierarchy; parent, flags, sub-teams
///   team-nest-open <KEY>|<PARENT>|workflow=on|off   pick a parent in the menu: the nest card and its preview
///   team-unnest-open <KEY>                    pick "No parent team": the un-nest confirmation
///   team-nest-status <own status>|<parent status>   the card's status menu
///   team-nest-label <label>|merge|rename=<name>     the card's label fix-up
///   team-nest-preview                         the open card: refusal, status rows, label clashes, joining
///   team-nest-apply                           the card's main button
///   team-nest-cancel                          the card's Cancel
///   team-inherit <KEY>|workflow=on|off / estimates=on|off   the hierarchy toggles (workflow on opens the card)
///   team-visibility <KEY>|restricted|private  the Visibility picker under a private parent
///   team-try-parent <KEY>|<PARENT or ->       re-parent as I am, straight to the server (its verdict)
///   team-view <KEY>                           the team's Issues view: count, then group|count rows
///   sidebar-fold <KEY,KEY…|->|workspace=on|off    fold these teams (and the Workspace section) in the sidebar
extension Automation {
    func subTeamsVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = SubTeamsUI.shared
        func team(_ key: String) -> Team? {
            ws.teams.values.first { $0.key.lowercased() == key.lowercased() }
        }
        // Waits until the outbox has drained (or the server refused), up to three seconds.
        func settled() async -> String {
            for _ in 0..<30 {
                try? await Task.sleep(for: .milliseconds(100))
                if ws.lastError != nil || ws.pendingCount == 0 { break }
            }
            try? await Task.sleep(for: .milliseconds(300))
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        }
        func on(_ s: String) -> Bool { s.hasSuffix("=on") || s == "on" || s.hasSuffix("=1") }
        let f = arg.components(separatedBy: "|")
        switch command {
        case "team-tree":
            let rows = SubTeams.sidebarRows(ws)
            return rows.isEmpty ? "none" : rows.map { "\($0.depth)|\($0.team.key)|\(ws.teamPath($0.team.id))" }.joined(separator: "\n")
        case "team-create-sub":
            guard f.count >= 3, let p = team(f[2]) else { return "error usage KEY|name|PARENT|workflow=on" }
            ws.lastError = nil
            let id = ws.createSubTeam(key: f[0], name: f[1], parent: p.id, inheritWorkflow: f.count > 3 ? on(f[3]) : true, color: p.color)
            let r = await settled()
            return r == "ok" ? "ok \(ws.teams[id]?.key ?? f[0]) under \(p.key)" : r
        case "team-hierarchy":
            guard let t = team(f[0]) else { return "error unknown team" }
            app.go(.settings(.team(t.id)))
            try? await Task.sleep(for: .milliseconds(300))
            app.settingsScrollTarget = "hierarchy"
            return hierarchyLines(t.id)
        case "team-nest-open":
            guard f.count >= 2, let t = team(f[0]), let p = team(f[1]) else { return "error usage KEY|PARENT|workflow=on" }
            app.go(.settings(.team(t.id)))
            try? await Task.sleep(for: .milliseconds(300))
            ui.open(ws, team: t.id, parent: p.id, inheritWorkflow: f.count > 2 ? on(f[2]) : nil)
            app.settingsScrollTarget = "hierarchy"
            try? await Task.sleep(for: .milliseconds(200))
            return previewLines()
        case "team-unnest-open":
            guard let t = team(f[0]) else { return "error unknown team" }
            app.go(.settings(.team(t.id)))
            try? await Task.sleep(for: .milliseconds(300))
            ui.open(ws, team: t.id, parent: nil)
            app.settingsScrollTarget = "hierarchy"
            return "ok"
        case "team-nest-status":
            guard let d = ui.draft, let p = d.parent, f.count >= 2 else { return "error no nest card open" }
            guard let own = ws.teamStates(d.team).first(where: { $0.name.lowercased() == f[0].lowercased() }),
                  let target = ws.teamStates(p).first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error unknown status" }
            ui.draft?.plan.statuses[own.id] = target.id
            return "ok \(own.name) → \(target.name)"
        case "team-nest-label":
            guard let d = ui.draft, f.count >= 2 else { return "error no nest card open" }
            let below = ws.teamAndSubTeams(d.team)
            guard let l = ws.labels.values.first(where: { $0.name.lowercased() == f[0].lowercased() && $0.teamId.map(below.contains) == true }) else { return "error unknown label" }
            if f[1].hasPrefix("rename=") {
                ui.draft?.plan.labels[l.id] = .rename("")
                ui.draft?.renames[l.id] = String(f[1].dropFirst("rename=".count))
            } else {
                ui.draft?.plan.labels[l.id] = .merge
            }
            return "ok"
        case "team-nest-preview":
            return previewLines()
        case "team-nest-apply":
            guard ui.draft != nil else { return "error no nest card open" }
            ws.lastError = nil
            ui.apply(ws)
            return await settled()
        case "team-nest-cancel":
            ui.draft = nil
            return "ok"
        case "team-inherit":
            guard f.count >= 2, let t = team(f[0]) else { return "error usage KEY|workflow=on" }
            ws.lastError = nil
            if f[1].hasPrefix("workflow") {
                if on(f[1]), let p = t.parentTeamId {
                    ui.open(ws, team: t.id, parent: p, inheritWorkflow: true)
                    return previewLines()
                }
                ws.updateTeam(t.id, ["inherit_workflow": .bool(false)])
            } else {
                ws.updateTeam(t.id, ["inherit_estimates": .bool(on(f[1]))])
            }
            return await settled()
        case "team-visibility":
            guard f.count >= 2, let t = team(f[0]) else { return "error usage KEY|restricted" }
            ws.lastError = nil
            ws.updateTeam(t.id, ["subteam_access": .string(f[1])])
            return await settled()
        case "team-try-parent":
            guard f.count >= 2, let t = team(f[0]) else { return "error usage KEY|PARENT" }
            let parent: String? = f[1] == "-" ? nil : team(f[1])?.id
            if f[1] != "-" && parent == nil { return "error unknown parent" }
            ws.lastError = nil
            ws.nestTeam(t.id, under: parent)
            let r = await settled()
            return r == "ok" ? "ok parent=\(ws.teams[t.id]?.parentTeamId.flatMap { ws.teams[$0]?.key } ?? "none")" : r
        case "sidebar-fold":
            let keys = f[0] == "-" ? [] : f[0].split(separator: ",").map(String.init)
            let ids = Set(keys.compactMap { team($0)?.id })
            ui.sidebarFold = .init(teams: ids, workspace: f.count > 1 && on(f[1]))
            try? await Task.sleep(for: .milliseconds(200))
            return "ok \(ids.count) folded"
        case "team-view":
            guard let t = team(f[0]) else { return "error unknown team" }
            app.go(.team(t.id))
            try? await Task.sleep(for: .milliseconds(300))
            let sections = ws.sections(IssueFilter(teamId: t.id), display: DisplayOptions())
            let teamsIn = Set(sections.flatMap(\.issues).map(\.teamId)).compactMap { ws.teams[$0]?.key }.sorted()
            return (["\(sections.flatMap(\.issues).count) issues from \(teamsIn.joined(separator: ","))"] + sections.map { "\($0.title)|\($0.issues.count)" }).joined(separator: "\n")
        default:
            return nil
        }
    }

    private func hierarchyLines(_ id: String) -> String {
        let ws = app.workspace
        guard let t = ws.teams[id] else { return "error unknown team" }
        return [
            "parent=\(t.parentTeamId.flatMap { ws.teams[$0]?.key } ?? "none")",
            "path=\(ws.teamPath(id))",
            "workflow=\(t.inheritWorkflow) estimates=\(t.inheritEstimates) private=\(t.isPrivate) visibility=\(t.subteamAccess)",
            "subteams=\(ws.subTeams(of: id).map(\.key).joined(separator: ","))",
            "mayReparent=\(SubTeams.mayReparent(ws, team: t))",
        ].joined(separator: "\n")
    }

    private func previewLines() -> String {
        let ws = app.workspace
        guard let d = SubTeamsUI.shared.draft, let p = d.parent else { return SubTeamsUI.shared.draft == nil ? "error no nest card open" : "unnest" }
        let pv = ws.nestPreview(team: d.team, parent: p, inheritWorkflow: d.inheritWorkflow)
        var lines = ["refusal=\(pv.refusal ?? "none") workflow=\(d.inheritWorkflow)"]
        for r in pv.statuses {
            let to = d.plan.statuses[r.id] ?? r.defaultTarget
            lines.append("status \(r.name) (\(r.issues)) → \(ws.states[to]?.name ?? "?")\(r.clash ? " clash" : "")")
        }
        for l in pv.labels { lines.append("label \(l.name) clash") }
        lines.append("joining=\(pv.joining.compactMap { ws.users[$0]?.name }.joined(separator: ","))")
        return lines.joined(separator: "\n")
    }
}
