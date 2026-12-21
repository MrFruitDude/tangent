import Foundation
import TangentKit

/// Automation verbs for team membership, team owners and the team lifecycle
/// (`TeamMembersViews.swift`). They set the same screen state and call the same workspace
/// methods as the page's menus and buttons. Writes wait briefly for the server and answer
/// `refused-by-server <reason>` when it refused them.
///
///   team-members <KEY>                       open Team settings › Members; rows: name|teamRole|workspaceRole
///   team-members-view <sort>|<types>|<search>   sort name|role|joined; types all or owner,member,guest
///   team-members-columns <col,col…>          email, role, workspaceRole, joined
///   team-members-select <email,email…>       replace the selection (bulk bar appears)
///   team-members-bulk promote|demote|remove  the bulk bar's buttons
///   team-member <email>|owner|member|remove  a row's menu
///   team-add-sheet <email,…>|<KEY,…>         open Add people with these picked
///   team-add-submit                          the sheet's Add button
///   team-join <KEY>                          the directory's Join (answers "ask" when a warning shows)
///   team-join-confirm <KEY>                  Join on the private-team warning
///   team-leave <KEY>                         the directory's Leave
///   team-policy <KEY>|join=open|invite / manage=on|off / config=on|off
///   team-retire <KEY>|ask|on|off|cancel-and-retire
///   team-delete <KEY>|ask|on|off             off restores from Recently deleted
///   teams-directory                          the directory: KEY|joined|join|invite, then retired and deleted
///   sidebar-teams                            "Your teams" keys, then "browsing <KEY>" when shown
///   team-may <KEY>                           what the app offers me: manage, join, add, configure
///   invite-assign <ISSUE>|<email>            open the issue and the picker's "Invite and assign…" sheet
///   lead-invite <project name>|<email>       the project lead picker's "Invite and assign…" sheet
///   invite-assign-submit                     the sheet's button; answers ok or the sheet's error
///   assignee <ISSUE> / lead <project name>   person|pending email (or none)
///   team-area <KEY>|settings|labels|templates|views=owners|members   one owner-only choice (MEM-11)
///   team-sharing <KEY>|off|owners|members    who shares the team's issues (TEAM-17, MEM-15)
///   team-label-try <KEY>|<name>              create a team label as I am (answers the server's verdict)
///   issue-share-open <ISSUE>                 open the issue and its Share dialog; candidates and current shares
///   issue-share-pick <email,…>               tick people in the dialog
///   issue-share-submit                       the dialog's Share button
///   issue-share-close                        the dialog's close button
///   issue-unshare <ISSUE>|<email>            the dialog's Remove
///   issue-shares <ISSUE>                     name|via issue, one per person it is shared with
///   issue-sharing <ISSUE>                    may share, shared with me, and what the replica holds of it
///   shared-with-me                           My issues › Shared: identifiers
///   issue-crumbs                             the open issue's breadcrumb, "Team › [page ›] KEY-n"
///   issue-offers <ISSUE>                     which sub-issue, relation and move actions the app offers on it
///   project-seen <project name>              the project's teams and issues as this replica holds them
extension Automation {
    func teamsVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = TeamsUI.shared
        func person(_ email: String) -> String? {
            ws.users.values.first { $0.email?.lowercased() == email.lowercased() }?.id
        }
        func issueRef(_ ident: String) -> String? {
            ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() }?.id
        }
        func team(_ key: String) -> Team? {
            ws.teams.values.first { $0.key.lowercased() == key.lowercased() }
        }
        func settled() async -> String {
            try? await Task.sleep(for: .milliseconds(500))
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        }
        let f = arg.components(separatedBy: "|")
        switch command {
        case "team-members":
            guard let t = team(f[0]) else { return "error unknown team" }
            ui.show(team: t.id)
            app.go(.settings(.team(t.id)))
            try? await Task.sleep(for: .milliseconds(300))
            app.settingsScrollTarget = "members"
            return memberLines(t.id)
        case "team-members-view":
            if let s = TeamMemberSort(rawValue: f[0]) { ui.sort = s } else if !f[0].isEmpty { return "error unknown sort" }
            if f.count > 1 {
                ui.types = f[1] == "all" || f[1].isEmpty ? [] : Set(f[1].split(separator: ",").compactMap { TeamMemberType(rawValue: String($0)) })
            }
            ui.search = f.count > 2 ? f[2] : ""
            ui.selection = []
            app.settingsScrollTarget = "members"
            return ui.listTeam.map(memberLines) ?? "error no member list open"
        case "team-members-columns":
            let cols = arg.split(separator: ",").compactMap { TeamMemberColumn(rawValue: String($0)) }
            ui.columns = TeamMemberColumn.allCases.filter(cols.contains)
            return "ok \(ui.columns.map(\.rawValue).joined(separator: ","))"
        case "team-members-select":
            guard let t = ui.listTeam else { return "error no member list open" }
            let ids = arg.split(separator: ",").compactMap { person(String($0)) }.compactMap { ws.membership(team: t, user: $0)?.id }
            ui.selection = Set(ids)
            app.settingsScrollTarget = "members"
            return "ok \(ids.count) selected"
        case "team-members-bulk":
            guard let id = ui.listTeam, let t = ws.teams[id], let action = TeamBulkAction(rawValue: arg) else {
                return "error usage: team-members-bulk promote|demote|remove"
            }
            ws.lastError = nil
            let targets = TeamRules.bulkTargets(ws, team: t, ids: ui.selection, action: action).map(\.id)
            switch action {
            case .promote: ws.setTeamRole(targets, owner: true)
            case .demote: ws.setTeamRole(targets, owner: false)
            case .remove: ws.removeMemberships(targets); ui.selection = []
            }
            return "\(await settled()) \(targets.count) changed"
        case "team-member":
            guard f.count == 2, let tid = ui.listTeam, let u = person(f[0]), let m = ws.membership(team: tid, user: u) else {
                return "error usage: team-member <email>|owner|member|remove (with a member list open)"
            }
            ws.lastError = nil
            switch f[1] {
            case "owner": ws.setTeamRole([m.id], owner: true)
            case "member": ws.setTeamRole([m.id], owner: false)
            case "remove": ws.removeMemberships([m.id])
            default: return "error unknown action"
            }
            return await settled()
        case "team-add-sheet":
            let people = f[0].split(separator: ",").compactMap { person(String($0)) }
            let teams = f.count > 1 ? f[1].split(separator: ",").compactMap { team(String($0))?.id } : ui.listTeam.map { [$0] } ?? []
            ui.adding = AddPeopleRequest(teams: Set(teams), people: Set(people))
            return "ok \(people.count) people, \(teams.count) teams"
        case "team-add-submit":
            guard let req = ui.adding else { return "error no Add people sheet open" }
            ws.lastError = nil
            let n = ws.addMembers(Array(req.people).sorted(), to: Array(req.teams).sorted())
            ui.adding = nil
            return "\(await settled()) \(n) added"
        case "team-join", "team-join-confirm":
            guard let t = team(arg) else { return "error unknown team" }
            app.go(.settings(.teams))
            if command == "team-join" {
                guard TeamRules.mayJoin(ws, team: t) else { return "refused the app does not offer Join for \(t.key)" }
                if TeamRules.joinNeedsWarning(ws, team: t) { ui.joinAsk = t.id; return "ask" }
            }
            ws.lastError = nil
            ws.joinTeam(t.id)
            ui.joinAsk = nil
            return await settled()
        case "team-leave":
            guard let t = team(arg) else { return "error unknown team" }
            ws.lastError = nil
            ws.leaveTeam(t.id)
            return await settled()
        case "team-policy":
            guard f.count == 2, let t = team(f[0]) else { return "error usage: team-policy <KEY>|join=open|invite / manage=on|off / config=on|off" }
            let kv = f[1].split(separator: "=", maxSplits: 1).map(String.init)
            guard kv.count == 2 else { return "error usage" }
            ws.lastError = nil
            switch kv[0] {
            case "join": ws.updateTeam(t.id, ["join_policy": .string(kv[1])])
            case "manage": ws.updateTeam(t.id, ["members_manage": .bool(kv[1] == "on")])
            case "config": ws.updateTeam(t.id, ["owner_only_config": .bool(kv[1] == "on")])
            default: return "error unknown policy"
            }
            app.settingsScrollTarget = "membership"
            return await settled()
        case "team-retire", "team-delete":
            guard f.count == 2, let t = team(f[0]) else { return "error usage: \(command) <KEY>|ask|on|off" }
            ws.lastError = nil
            let retire = command == "team-retire"
            switch f[1] {
            case "ask":
                app.go(.settings(.team(t.id)))
                if retire { ui.retireAsk = t.id; ui.deleteAsk = nil } else { ui.deleteAsk = t.id; ui.retireAsk = nil }
                try? await Task.sleep(for: .milliseconds(300))
                app.settingsScrollTarget = "lifecycle"
                return retire ? "ok \(TeamRules.openIssues(ws, team: t.id).count) open issues" : "ok"
            case "on", "off":
                if retire { ws.setTeamRetired(t.id, f[1] == "on") } else { ws.setTeamDeleted(t.id, f[1] == "on") }
            case "cancel-and-retire" where retire:
                ws.cancelOpenIssues(team: t.id)
                ws.setTeamRetired(t.id, true)
            default: return "error unknown step"
            }
            ui.retireAsk = nil; ui.deleteAsk = nil
            return await settled()
        case "teams-directory":
            var lines = TeamRules.directory(ws).map { t in
                "\(t.key)|\(TeamRules.isMember(ws, team: t.id) ? "joined" : TeamRules.mayJoin(ws, team: t) ? "join" : "invite")\(t.isPrivate ? "|private" : "")"
            }
            lines += TeamRules.retired(ws).map { "\($0.key)|retired" }
            lines += TeamRules.recentlyDeleted(ws).map { "\($0.key)|deleted|purge \(TeamRules.purgeDate($0).map { ISO8601DateFormatter().string(from: $0) } ?? "")" }
            return lines.isEmpty ? "none" : lines.joined(separator: "\n")
        case "sidebar-teams":
            var lines = TeamRules.sidebarTeams(ws).map(\.key)
            if let b = TeamRules.browsing(ws, teamId: app.destination.teamId) { lines.append("browsing \(b.key)") }
            return lines.isEmpty ? "none" : lines.joined(separator: "\n")
        case "team-may":
            guard let t = team(arg) else { return "error unknown team" }
            return [
                "manage=\(TeamRules.manages(ws, team: t.id))",
                "join=\(TeamRules.mayJoin(ws, team: t))",
                "add=\(TeamRules.mayAddOthers(ws, team: t))",
                "configure=\(TeamRules.mayConfigure(ws, team: t))",
                "labels=\(TeamRules.mayEdit(ws, team: t, area: .labels))",
                "templates=\(TeamRules.mayEdit(ws, team: t, area: .templates))",
                "views=\(TeamRules.mayEdit(ws, team: t, area: .views))",
                "sharing=\(t.issueSharing)",
            ].joined(separator: " ")
        case "team-area":
            guard f.count == 2, let t = team(f[0]) else { return "error usage: team-area <KEY>|<area>=owners|members" }
            let kv = f[1].split(separator: "=", maxSplits: 1).map(String.init)
            guard kv.count == 2, let area = TeamArea(rawValue: kv[0]) else { return "error unknown area" }
            ws.lastError = nil
            ws.updateTeam(t.id, [area.field: area.value(ownerOnly: kv[1] == "owners")])
            app.settingsScrollTarget = "membership"
            return await settled()
        case "team-sharing":
            guard f.count == 2, let t = team(f[0]), let mode = IssueSharingMode(rawValue: f[1]) else { return "error usage: team-sharing <KEY>|off|owners|members" }
            ws.lastError = nil
            ws.updateTeam(t.id, ["issue_sharing": .string(mode.rawValue)])
            app.settingsScrollTarget = "membership"
            return await settled()
        case "team-label-try":
            guard f.count == 2, let t = team(f[0]) else { return "error usage: team-label-try <KEY>|<name>" }
            ws.lastError = nil
            _ = ws.createLabel(name: f[1], teamId: t.id)
            return await settled()
        case "issue-share-open":
            guard let id = issueRef(arg), let issue = ws.issues[id] else { return "error unknown issue" }
            IssueSharingUI.shared.open(id, app: app)
            try? await Task.sleep(for: .milliseconds(300))
            if let why = IssueSharingRules.refusal(ws, issue: issue) { return "refused \(why)" }
            let cands = IssueSharingRules.candidates(ws, issue: issue).compactMap(\.email)
            let shared = ws.sharedWith(id).compactMap { ws.users[$0.user]?.email }
            return "ok candidates \(cands.joined(separator: ",")) | shared \(shared.joined(separator: ","))"
        case "issue-share-pick":
            let ui = IssueSharingUI.shared
            guard ui.issueId != nil else { return "error no Share dialog open" }
            ui.picked = Set(arg.split(separator: ",").compactMap { person(String($0)) })
            return "ok \(ui.picked.count) picked"
        case "issue-share-close":
            IssueSharingUI.shared.close()
            return "ok"
        case "issue-share-submit":
            let ui = IssueSharingUI.shared
            guard ui.issueId != nil else { return "error no Share dialog open" }
            let n = ui.submit(ws)
            return "\(await settled()) \(n) shared"
        case "issue-unshare":
            guard f.count == 2, let id = issueRef(f[0]), let u = person(f[1]),
                  let share = ws.issueShares(of: id).first(where: { $0.userId == u }) else { return "error no such share" }
            ws.lastError = nil
            ws.unshareIssue([share.id])
            return await settled()
        case "issue-shares":
            guard let id = issueRef(arg) else { return "error unknown issue" }
            let lines = ws.sharedWith(id).map { "\(ws.users[$0.user]?.name ?? $0.user)|\(ws.issues[$0.via].map(ws.identifier) ?? $0.via)" }
            return lines.isEmpty ? "none" : lines.joined(separator: "\n")
        case "issue-sharing":
            guard let id = issueRef(arg), let i = ws.issues[id] else { return "error unknown issue" }
            return [
                "may=\(IssueSharingRules.mayShare(ws, issue: i))",
                "sharedWithMe=\(ws.isSharedWithMe(id))",
                "project=\(i.projectId.flatMap { ws.projects[$0]?.name } ?? "none")",
                "cycle=\(i.cycleId ?? "none")",
                "teamListed=\(ws.sortedTeams.contains { $0.id == i.teamId })",
            ].joined(separator: " ")
        case "issue-crumbs":
            guard let id = app.openIssueId, let i = ws.issues[id] else { return "error no issue open" }
            let trail = HeaderBar.issueTrail(app, i)
            return [ws.teams[trail.teamId]?.name, trail.page, ws.identifier(i)].compactMap { $0 }.joined(separator: " › ")
        case "issue-offers":
            guard let id = issueRef(arg) else { return "error unknown issue" }
            let owns = IssueSharingRules.mayRestructure(ws, [id])
            let hierarchy = CommandPalette.hierarchyCommands(app, id).map(\.title)
            return "subIssueAdd=\(owns) relationAdd=\(owns) moveTeam=\(owns) archiveDelete=\(owns) hierarchyCommands=\(hierarchy.isEmpty ? "none" : hierarchy.joined(separator: ","))"
        case "shared-with-me":
            let ids = ws.sharedWithMeIds.compactMap { ws.issues[$0] }.map(ws.identifier).sorted()
            return ids.isEmpty ? "none" : ids.joined(separator: ",")
        case "project-seen":
            guard let p = ws.projects.values.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error unknown project" }
            let teams = p.teamIds.compactMap { ws.teams[$0]?.key }.joined(separator: ",")
            let issues = ws.issues(inProject: p.id).map(ws.identifier).sorted().joined(separator: ",")
            return "teams=\(teams) lead=\(p.leadTeamId.flatMap { ws.teams[$0]?.key } ?? "none") issues=\(issues)"
        case "invite-assign", "lead-invite":
            guard f.count == 2 else { return "error usage: \(command) <ISSUE or project>|<email>" }
            let assign = InviteAssignUI.shared
            guard InviteAssignUI.mayInvite(app) else { return "refused the app does not offer Invite and assign" }
            if command == "invite-assign" {
                guard let id = issueRef(f[0]) else { return "error unknown issue" }
                app.open(id)
                try? await Task.sleep(for: .milliseconds(300))
                assign.start(.issues([id]))
            } else {
                guard let p = ws.projects.values.first(where: { $0.name.lowercased() == f[0].lowercased() }) else { return "error unknown project" }
                app.go(.project(p.id))
                try? await Task.sleep(for: .milliseconds(300))
                assign.start(.projectLead(p.id))
            }
            assign.email = f[1]
            return "ok teams \(assign.teams(app).compactMap { ws.teams[$0]?.key }.joined(separator: ","))"
        case "invite-assign-submit":
            let assign = InviteAssignUI.shared
            guard assign.request != nil else { return "error no Invite and assign sheet open" }
            guard await assign.submit(app) else { return "refused \(assign.error ?? "")" }
            return await settled()
        case "assignee":
            guard let id = issueRef(arg), let i = ws.issues[id] else { return "error unknown issue" }
            return "\(i.assigneeId.flatMap { ws.users[$0]?.name } ?? "none")|\(i.pendingAssigneeEmail ?? "none")"
        case "lead":
            guard let p = ws.projects.values.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error unknown project" }
            return "\(p.leadId.flatMap { ws.users[$0]?.name } ?? "none")|\(p.pendingLeadEmail ?? "none")"
        default:
            return nil
        }
    }

    private func memberLines(_ team: String) -> String {
        let ui = TeamsUI.shared
        let rows = TeamRules.memberRows(app.workspace, team: team, sort: ui.sort, types: ui.types, search: ui.search)
        return rows.isEmpty ? "none" : rows.map { "\($0.name)|\($0.teamRole)|\($0.workspaceRole)" }.joined(separator: "\n")
    }
}
