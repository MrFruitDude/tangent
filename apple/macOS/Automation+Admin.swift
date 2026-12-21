import Foundation
import TangentKit

/// Automation verbs for member administration and the audit log (`MemberAdmin.swift`,
/// `AuditLog.swift`). They call the same model methods the page's menus and buttons do.
///
///   members-filter <all|active|suspended|pending|departed>[|<role,role…>][|<search>]
///   members                                 the rows on screen: name|role|state, one per line
///   members-select <email,email…>           replace the selection (bulk bar appears)
///   members-bulk <role:<role>|suspend|reactivate>   act on the selection
///   member-role <email>|<role>              the row's role menu
///   member-suspend <email> / member-reactivate <email> / member-remove <email>
///   who-admins                              the command menu's "Who are the admins?"
///   open-url <tangent://…>                  the app's URL handler (e.g. tangent://settings/admins)
///   permission <key>|<owner|admin|member>   Workspace permissions' menu
///   audit [<type or category.>][|<actor email>]   open the audit log with these filters
///   audit-events                            the rows on screen: type|description|ip (country)
///   team-private <KEY>|ask|on|off           Team settings › Access (ask: the confirmation)
///   may <permission>                        whether the app offers that workspace action
///   sidebar-items                           workspace-wide entries offered to this person
///   member-profile <email>                  the row's avatar/name: open the person's profile
///   profile                                 the open profile: name|state badge|assigned count
///   audit-hide-signins on|off               the audit log's "Hide sign-ins" box
///   settings-page                           the settings page actually shown (guests: Account only)
///   owner-powers                            billing, exports, audit: what this person is offered
extension Automation {
    func adminVerb(_ command: String, _ arg: String) async -> String? {
        let model = app.memberAdmin
        let ws = app.workspace
        func person(_ email: String) -> String? {
            ws.users.values.first { $0.email?.lowercased() == email.lowercased() }?.id
        }
        func outcome(_ ok: Bool) -> String { ok ? "ok" : "error \(model.error ?? "failed")" }
        switch command {
        case "members-filter":
            let f = arg.components(separatedBy: "|")
            model.state = f[0] == "all" || f[0].isEmpty ? nil : MemberState(rawValue: f[0])
            model.roles = f.count > 1 ? Set(f[1].split(separator: ",").map(String.init)) : []
            model.search = f.count > 2 ? f[2] : ""
            model.selection = []
            app.go(.settings(.members))
            await model.refresh(app)
            return "ok \(model.rows(app).count) rows"
        case "members":
            // What the page lists: guests see only the owners and admins.
            return (MemberRules.seesFullMemberList(ws.me) ? model.rows(app) : model.adminRows(app)).map { "\($0.name)|\($0.role)|\($0.state.rawValue)" }.joined(separator: "\n")
        case "members-select":
            let ids = arg.split(separator: ",").compactMap { person(String($0)) }
            model.selection = Set(ids)
            return "ok \(ids.count) selected"
        case "members-bulk":
            let ids = model.selection
            if arg.hasPrefix("role:") { return outcome(await model.change(ids, role: String(arg.dropFirst(5)), app)) }
            if arg == "suspend" { return outcome(await model.change(ids, active: false, app)) }
            if arg == "reactivate" { return outcome(await model.change(ids, active: true, app)) }
            return "error usage: members-bulk role:<role>|suspend|reactivate"
        case "member-role":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let id = person(f[0]) else { return "error usage: member-role <email>|<role>" }
            return outcome(await model.change([id], role: f[1], app))
        case "member-suspend", "member-reactivate":
            guard let id = person(arg) else { return "error no such person" }
            return outcome(await model.change([id], active: command == "member-reactivate", app))
        case "member-remove":
            guard let id = person(arg) else { return "error no such person" }
            await model.remove(id, app)
            return model.error.map { "error \($0)" } ?? "ok"
        case "who-admins":
            model.showAdmins(); app.go(.settings(.members))
            return MemberRules.admins(Array(ws.users.values)).map { "\($0.name)|\($0.role)" }.joined(separator: "\n")
        case "open-url":
            guard let url = URL(string: arg) else { return "error bad url" }
            app.handle(url)
            return "ok"
        case "permission":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2 else { return "error usage: permission <key>|<role>" }
            await model.setPermission(f[0], f[1], app)
            return model.error.map { "error \($0)" } ?? "ok \(model.permissions?.permissions[f[0]] ?? "?")"
        case "audit":
            let f = arg.components(separatedBy: "|")
            app.auditLog.type = f[0]
            app.auditLog.actor = f.count > 1 ? f[1] : ""
            app.go(.settings(.auditLog))
            await app.auditLog.load(app)
            return app.auditLog.error.map { "error \($0)" } ?? "ok \(app.auditLog.events.count) events"
        case "audit-events":
            return app.auditLog.events.map { e in
                "\(e.type)|\(MemberAdminAPI.describe(e, users: ws.users))|\(e.ip ?? "-")\(e.country.map { " (\($0))" } ?? "")"
            }.joined(separator: "\n")
        case "team-private":
            // "team-private <KEY>|ask|on|off": ask opens the confirmation the switch shows.
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let team = ws.team(forKey: f[0]) else { return "error usage: team-private <KEY>|ask|on|off" }
            switch f[1] {
            case "ask": app.go(.settings(.team(team.id))); app.teamPrivacyConfirm = team.id
            case "on", "off":
                guard ws.me?.isAdmin == true else { return "error only workspace admins can make a team private or public" }
                TeamAccessSection.setPrivate(team.id, f[1] == "on", app)
            default: return "error usage: team-private <KEY>|ask|on|off"
            }
            return "ok"
        case "may":
            // "may <permission>": what the app offers this person (New team, invite, …).
            await model.refresh(app)
            return MemberRules.may(arg, me: ws.me, permissions: model.permissions) ? "yes" : "no"
        case "sidebar-items":
            // Workspace-wide entries the sidebar and settings offer this person.
            var out: [String] = []
            if MemberRules.seesWorkspaceWide(ws.me) { out += ["views", "integrations"] }
            if MemberRules.may("create_teams", me: ws.me, permissions: model.permissions) { out.append("new-team") }
            if ws.me?.isOwner == true { out.append("audit-log") }
            if MemberRules.holdsBilling(ws.me) { out.append("usage") }
            if MemberRules.exportsWorkspace(ws.me) { out.append("export") }
            if MemberRules.seesWorkspaceWide(ws.me) { out += ["settings-workspace", "explore-teams"] }
            if ws.customersEnabled && MemberRules.seesWorkspaceWide(ws.me) { out.append("customers") }
            return out.joined(separator: ",")
        case "member-profile":
            guard let id = person(arg) else { return "error no such person" }
            MemberProfile.open(id, app)
            return "ok"
        case "profile":
            guard case .user(let id) = app.destination else { return "error no profile open" }
            let u = ws.users[id]
            return "\(u?.name ?? id)|\(MemberRules.profileBadge(u) ?? "-")|\(ws.assignedIssues(id).count) assigned"
        case "audit-hide-signins":
            app.auditLog.hideSignIns = arg == "on"
            app.go(.settings(.auditLog))
            await app.auditLog.load(app)
            let signins = app.auditLog.events.filter { $0.type == "auth.signin" }.count
            return app.auditLog.error.map { "error \($0)" } ?? "ok \(app.auditLog.events.count) events, \(signins) sign-ins"
        case "settings-page":
            guard case .settings(let page) = app.destination else { return "error not in settings" }
            return "asked \(page.accessName) shown \(SettingsPage.shown(page, me: ws.me).accessName)"
        case "owner-powers":
            return "billing=\(MemberRules.holdsBilling(ws.me) ? "yes" : "no") exports=\(MemberRules.exportsWorkspace(ws.me) ? "yes" : "no") audit=\(ws.me?.isOwner == true ? "yes" : "no") security=\(MemberRules.changesSecurity(ws.me) ? "yes" : "no")"
        default:
            return nil
        }
    }
}
