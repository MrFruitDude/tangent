import Foundation
import TangentKit

/// Automation verbs for Settings › Workspace and the workspace switcher
/// (`WorkspaceSettingsViews.swift`, `WorkspaceSwitcher.swift`). They call the same model
/// methods as the page's fields, buttons and menus.
///
///   ws                                       the synced workspace row and the admin answer
///   ws-open                                  Settings › Workspace, loaded
///   ws-set name|url_key|fiscal <value>       the page's fields (fiscal: 1-12)
///   ws-logo <png path>                       Upload logo (the file the open panel would pick)
///   ws-domains <a.com, b.org | ->            Approved email domains' Save
///   ws-link reset|off                        the invite link's Reset / Turn off (reset prints the link)
///   ws-announce <title>|<body>|<KEY,KEY or ->   Send announcement (- = everyone)
///   ws-delete request|confirm <code>|cancel   the Delete workspace section
///   ws-leave                                 Profile › Leave workspace
///   accounts                                 the switcher's rows: title|subtitle|active
///   account-add <server>|<token>             "Add a workspace…" then the sign-in screen's token path
///   account-switch <title or row number>     pick a workspace in the switcher; waits until it is live
///   workspace-switcher                       the command menu's switcher (what O then W opens)
///   ws-profile                               Settings › Profile at its Leave workspace section
///   announcement-open                        the inbox, newest announcement open
///   ws-scroll top|onboarding|joining|announcements|delete   scroll the page to a section
extension Automation {
    func workspaceVerb(_ command: String, _ arg: String) async -> String? {
        let model = app.workspaceSettings
        func outcome() -> String { model.error.map { "error \($0)" } ?? "ok" }
        switch command {
        case "ws":
            let i = app.workspace.info
            var out = "name=\(i?.name ?? "-") key=\(i?.urlKey ?? "-") fiscal=\(i?.fiscalYearStartMonth ?? 0) logo=\(i?.logoUrl ?? "-") deletion=\(i?.deletionDueAt.map { ISO8601DateFormatter().string(from: $0) } ?? "-")"
            if let a = model.admin {
                out += " editable=\(a.editable) domains=\(a.approvedDomains.joined(separator: ",")) link=\(a.inviteLink ?? "-") codeSent=\(a.deletionCodeSent)"
            }
            return out
        case "ws-open":
            app.go(.settings(.workspace))
            await model.load(app)
            return outcome()
        case "ws-set":
            let f = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard f.count == 2 else { return "error usage: ws-set name|url_key|fiscal <value>" }
            switch f[0] {
            case "name": await model.update(app, ["name": f[1]])
            case "url_key": await model.update(app, ["url_key": f[1]])
            case "fiscal": await model.update(app, ["fiscal_year_start_month": Int(f[1]) ?? 0])
            default: return "error unknown field \(f[0])"
            }
            return outcome()
        case "ws-logo":
            guard let data = FileManager.default.contents(atPath: arg) else { return "error no file at \(arg)" }
            await model.uploadLogo(app, data: data, filename: (arg as NSString).lastPathComponent)
            return outcome()
        case "ws-domains":
            model.domainsDraft = arg == "-" ? "" : arg
            await model.saveDomains(app)
            return model.error.map { "error \($0)" } ?? "ok \(model.admin?.approvedDomains.joined(separator: ",") ?? "")"
        case "ws-link":
            if arg == "off" { await model.disableLink(app); return outcome() }
            await model.resetLink(app)
            return model.error.map { "error \($0)" } ?? (model.admin?.inviteLink ?? "error no link")
        case "ws-announce":
            let f = arg.components(separatedBy: "|")
            guard f.count >= 2 else { return "error usage: ws-announce <title>|<body>|<KEY,KEY or ->" }
            model.announceTitle = f[0]
            model.announceBody = f[1]
            model.announceTeams = Set(f.count > 2 && f[2] != "-" ? f[2].split(separator: ",").compactMap { app.workspace.team(forKey: String($0))?.id } : [])
            await model.announce(app)
            return model.error.map { "error \($0)" } ?? "ok \(model.notice ?? "")"
        case "ws-delete":
            let f = arg.split(separator: " ").map(String.init)
            switch f.first {
            case "request": await model.requestDeletion(app)
            case "confirm":
                model.deletionCode = f.count > 1 ? f[1] : ""
                await model.confirmDeletion(app)
            case "cancel": await model.cancelDeletion(app)
            default: return "error usage: ws-delete request|confirm <code>|cancel"
            }
            return outcome()
        case "ws-leave":
            return await app.leaveWorkspace().map { "error \($0)" } ?? "ok accounts=\(app.accounts.accounts.count) signedOut=\(app.needsConnection)"
        case "accounts":
            let rows = app.accounts.switcherRows.map { "\($0.title)|\($0.subtitle)|\($0.active ? "active" : "-")\($0.needsSignIn ? "|sign-in-again" : "")" }
            return (rows + [app.accountNotice.map { "notice: \($0)" }, app.needsConnection ? "sign-in screen: \(app.connectForm.server) \(app.signInAgainNotice ?? "")" : nil].compactMap { $0 }).joined(separator: "\n")
        case "account-add":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let url = URL(string: f[0]) else { return "error usage: account-add <server>|<token>" }
            app.startAddingAccount()
            if let n = app.accountNotice { return "error \(n)" }
            app.connect(url: url, token: f[1])
            return await waitLive()
        case "account-switch":
            let rows = app.accounts.switcherRows
            let row = Int(arg).flatMap { rows.indices.contains($0 - 1) ? rows[$0 - 1] : nil } ?? rows.first { $0.title.lowercased() == arg.lowercased() }
            guard let row else { return "error no workspace '\(arg)'" }
            guard app.switchAccount(row.id) else { return app.needsConnection ? "sign-in screen \(app.connectForm.server): \(app.signInAgainNotice ?? "")" : "error \(app.accountNotice ?? "not switched")" }
            return await waitLive()
        case "ws-scroll":
            // top | onboarding | joining | announcements | delete
            app.settingsScrollTarget = arg
            try? await Task.sleep(nanoseconds: 300_000_000)
            return "ok"
        case "ws-profile":
            // Settings › Profile, scrolled to "Leave workspace"; "ws-profile ask" opens its confirmation.
            app.go(.settings(.account))
            try? await Task.sleep(nanoseconds: 300_000_000)
            app.settingsScrollTarget = "leave"
            try? await Task.sleep(nanoseconds: 300_000_000)
            return "ok"
        case "announcement-open":
            // The inbox with the newest announcement selected (its row and detail pane).
            guard let n = app.workspace.notifications.values.filter({ $0.kind == .announcement && $0.deletedAt == nil }).max(by: { $0.createdAt < $1.createdAt }) else { return "error no announcement in the inbox" }
            app.go(.inbox)
            app.openNotification(n.id)
            return "ok \(n.data["title"]?.string ?? "")|\(app.workspace.alertText(n).body)"
        case "workspace-switcher":
            app.palette = .workspaces
            return "ok"
        default:
            return nil
        }
    }

    /// Wait (up to 15 s) for the open account to be live with its people and teams loaded.
    private func waitLive() async -> String {
        for _ in 0..<150 {
            if app.sync.status == .live, app.workspace.meId != nil, !app.workspace.teams.isEmpty {
                app.noteAccountDetails()
                return "ok \(app.workspace.info?.name ?? "-") as \(app.workspace.me?.name ?? "-")"
            }
            try? await Task.sleep(nanoseconds: 100_000_000)
        }
        return "error not live: \(app.sync.status)"
    }
}
