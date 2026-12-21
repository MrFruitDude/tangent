import Foundation
import TangentKit

/// Automation verbs for Settings › API (`APISettings.swift`). They call the same model methods
/// the page's menus and buttons do.
///
///   api                                     open Settings › API and load it
///   api-keys                                your keys: label|summary, one per line
///   api-mint <label>[|<level,level…>][|<TEAM,TEAM…>]   the New key form's Create
///   api-revoke <label>                      Revoke on one of your keys
///   api-all-keys                            the admin list: label|owner|summary
///   api-revoke-any <label>|<owner email>    Revoke on a key in the admin list
///   api-revoke-all                          "Revoke all", confirmed
///   api-authorizations                      apps you authorized: name|scopes
///   api-revoke-app <name>                   Revoke on an authorized app
///   api-requests                            requests: requester|app|status|reason
///   api-decide <app name>|<approve|decline> Approve or Decline on the pending request
///   api-apps                                registered apps: name|detail
///   api-rotate <app name>|<client|signing>  New client secret / New signing secret
///   api-scroll <keys|authorized|requests|apps|workspace-keys>   bring a section into view
///   inbox-open-app-request <app name>       open the newest app request notification
extension Automation {
    func apiAccessVerb(_ command: String, _ arg: String) async -> String? {
        let model = app.apiAccess
        let ws = app.workspace
        func outcome(_ ok: Bool) -> String { ok ? "ok" : "error \(model.error ?? "failed")" }
        func summary(_ k: APIKey) -> String { APIAccessRules.summary(scopes: k.scopes, teamIds: k.teamIds) { ws.teams[$0]?.key } }
        switch command {
        case "api":
            app.go(.settings(.api))
            await app.memberAdmin.refresh(app)
            await model.load(app)
            return model.error.map { "error \($0)" } ?? "ok \(model.myKeys.count) keys, \(model.authorizations.count) apps, \(model.requests.count) requests"
        case "api-keys":
            return model.myKeys.map { "\($0.label)|\(summary($0))" }.joined(separator: "\n")
        case "api-mint":
            let f = arg.components(separatedBy: "|")
            model.label = f[0]
            model.levels = f.count > 1 ? Set(f[1].split(separator: ",").map(String.init)) : []
            model.teams = f.count > 2 ? f[2].split(separator: ",").compactMap { k in ws.teams.values.first { $0.key == String(k) }?.id } : []
            let ok = await model.mint(app)
            return ok ? "ok \(model.minted.map { String($0.key.prefix(16)) + "…" } ?? "")" : outcome(false)
        case "api-revoke":
            guard let k = model.myKeys.first(where: { $0.label == arg }) else { return "error no key \(arg)" }
            return outcome(await model.revoke(k, anyone: false, app))
        case "api-all-keys":
            return model.allKeys.map { "\($0.label)|\($0.userName)|\(summary($0))" }.joined(separator: "\n")
        case "api-revoke-any":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let k = model.allKeys.first(where: { $0.label == f[0] && $0.userEmail?.lowercased() == f[1].lowercased() }) else { return "error usage: api-revoke-any <label>|<owner email>" }
            return outcome(await model.revoke(k, anyone: true, app))
        case "api-revoke-all":
            return await model.revokeAll(app).map { "ok \($0) revoked" } ?? outcome(false)
        case "api-authorizations":
            return model.authorizations.map { "\($0.name)|\($0.scopes.joined(separator: " "))" }.joined(separator: "\n")
        case "api-revoke-app":
            guard let a = model.authorizations.first(where: { $0.name == arg }) else { return "error no app \(arg)" }
            return outcome(await model.revokeAuthorization(a, app))
        case "api-requests":
            return model.requests.map { "\($0.requesterName)|\($0.appName)|\($0.status)|\($0.reason)" }.joined(separator: "\n")
        case "api-decide":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let r = model.requests.first(where: { $0.appName == f[0] && $0.isPending }) else { return "error no pending request for \(f[0])" }
            return outcome(await model.decide(r.id, approve: f[1] == "approve", app))
        case "api-vscode-register":
            guard let server = app.sync.serverURL else { return "error no server" }
            return APIAccessAPI.editorRegistrationURL(server)?.absoluteString ?? "error no registration URL"
        case "api-vscode-copy":
            guard let server = app.sync.serverURL, let client = model.apps.first(where: { $0.name == arg }),
                  let setup = APIAccessAPI.editorSetup(server, clientID: client.clientId, callbacks: client.redirectUris)
            else { return "error no editor app" }
            app.copy(setup)
            return setup
        case "api-apps":
            return model.apps.map { "\($0.name)|\($0.public ? "public" : "private")|\($0.listing)" }.joined(separator: "\n")
        case "api-listing":
            let f = arg.components(separatedBy: "|")
            guard let a = model.apps.first(where: { $0.name == f[0] }), let revision = a.listingRevision else { return "error no listing" }
            model.editListing(a)
            if f.count == 1 { return a.listing }
            switch f[1] {
            case "reload":
                await model.reloadListing(a.id, app)
                return outcome(model.error == nil)
            case "approve", "decline":
                return outcome(await model.changeListing(a, .review(approve: f[1] == "approve", revision: revision), app))
            case "withdraw": return outcome(await model.changeListing(a, .withdraw, app))
            case "draft", "submit":
                guard f.count >= 4 else { return "error expected name|draft or submit|install URL|catalog ID|image URLs…" }
                model.installPage = f[2]; model.catalogID = f[3]; model.showcase = f.dropFirst(4).joined(separator: "\n")
                if f[1] == "draft" { return "ok draft" }
                return outcome(await model.changeListing(a, model.submission, app))
            default: return "error unknown action"
            }
        case "api-events":
            let f = arg.components(separatedBy: "|")
            guard let a = model.apps.first(where: { $0.name == f[0] }), let events = a.webhookEvents else { return "error no app events" }
            model.editEvents(a)
            if f.count == 1 { return "ok " + events.sorted().joined(separator: ",") }
            model.eventSelection = Set(f[1].split(separator: ",").map(String.init))
            if f.count > 2 && f[2] == "draft" { return "ok draft" }
            return outcome(await model.saveEvents(a, app))
        case "api-rotate":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let a = model.apps.first(where: { $0.name == f[0] }) else { return "error usage: api-rotate <app>|<client|signing>" }
            return outcome(await model.rotate(a, signing: f[1] == "signing", app))
        case "api-scroll":
            model.scrollTarget = arg
            try? await Task.sleep(for: .milliseconds(400))
            return "ok"
        case "inbox-open-app-request":
            guard let n = ws.inbox().first(where: { $0.isAppRequest && $0.data["app_name"]?.string == arg }) else { return "error no app request for \(arg)" }
            app.go(.inbox)
            app.openNotification(n.id)
            await model.load(app)
            return "ok \(n.kind.rawValue)"
        default:
            return await webhooksVerb(command, arg)  // Automation+Webhooks.swift
        }
    }
}
