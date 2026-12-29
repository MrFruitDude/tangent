#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Settings › Asks › Email and Web forms (AsksEmailSettings.swift), driven through the calls the
/// page makes. One verb, `askmail <sub> <args>`:
///
///     askmail open                                     Settings › Asks, loads both sections; prints state
///     askmail state                                    every address and the portal as the page holds them
///     askmail new <name>|<TEAM>|<template|->           "New address", Create
///     askmail expand <name> | collapse <name>          opens or closes an address card
///     askmail guide <provider|none>                    opens a forwarding guide (google_workspace, microsoft_365, gmail, other)
///     askmail set <name>|<key>|<value>                 team (KEY), template (name or -), sync on|off, customers on|off, sender, forwarding
///     askmail reply <name>|<created|completed|canceled>|on|off
///     askmail reply-text <name>|<kind>|<text>          edits and saves an auto-reply ("\n" for line breaks)
///     askmail verify <name>                            "Check DNS records"
///     askmail scroll email|portal|saml|domain|<name>|name <name>|sender <name>|replies <name>|delete <name>   scrolls the page there
///     askmail page-new <name>                          "New page", Create page
///     askmail page-forms <page>|<template>,<template>  sets a page's forms
///     askmail page-reply <page>|<text>                 a page's confirmation email
///     askmail page-open <page>                         opens a page card
///     askmail portal <domain|sender>|<value>           Custom domain fields, Save
///     askmail portal-metadata <path to XML>            "Import metadata" with that file's XML
///     askmail portal-verify                            "Verify domain"
///     askmail rename <name>|<new name>                 the address's Name field, Save
///     askmail delete-ask <name> | delete <name>        "Delete address" (shows the confirmation) | confirms it
///     askmail page-edit <page>|<name>|<description>|<address>   the page's fields, "Save page"
///     askmail page-draft <page>|<name>|<description>|<address>  fills the fields without saving
///     askmail page-move <page>|up|down                 the page's arrows
///     askmail thread <KEY-n|last>                         opens the issue; prints its comments and which root is the synced email thread
extension Automation {
    func askEmailVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "askmail" else { return nil }
        let ws = app.workspace
        let ui = AskEmailUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: askmail <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        func settle() async { try? await Task.sleep(for: .milliseconds(500)) }
        func address(_ name: String) -> AskEmailChannel? {
            ui.list?.channels.first { $0.name.lowercased() == name.lowercased() || $0.channelId == name || $0.alias == name }
        }
        func page(_ name: String) -> PortalPage? {
            ui.portal?.pages.first { $0.name.lowercased() == name.lowercased() || $0.slug == name || $0.id == name }
        }
        func state() -> String {
            var lines: [String] = []
            for c in ui.list?.channels ?? [] {
                let replies = AskEmailRules.replyKinds.map { k in "\(k.key)=\(c.autoReplies[k.key]?.enabled == true ? (c.autoReplies[k.key]?.custom == true ? "custom" : "on") : "off")" }.joined(separator: ",")
                lines.append("address \(c.name) \(c.address ?? c.alias) team=\(c.teamId.flatMap { ws.teams[$0]?.key } ?? "-") template=\(c.templateId.flatMap { ws.templates[$0]?.name } ?? "-") sync=\(c.syncReplies) customers=\(c.customerRequests) replies[\(replies)] from=\(c.repliesFrom) replyTo=\(c.repliesReplyTo ?? "-") company=\(c.usesCompanySender) forwarding=\(c.forwardingAddress ?? "-") code=\(c.forwardingConfirmation?.code ?? "-")")
                if let d = c.senderDomain { lines.append("  sender \(d.domain) verified=\(d.verified) " + d.records.map { "\($0.kind ?? "?")=\($0.status)" }.joined(separator: " ")) }
            }
            if let p = ui.portal {
                lines.append("portal enabled=\(p.enabled) url=\(p.portalUrl) domain=\(p.domain ?? "-") verified=\(p.domainVerified) from=\(p.repliesFrom) saml=\(p.saml.configured) idp=\(p.saml.idpEntityId ?? "-") acs=\(p.saml.serviceProvider.acsUrl)")
                for pg in PortalRules.ordered(p.pages) { lines.append("  page \(pg.name) /asks/\(pg.slug) position=\(pg.position) description=\(pg.description.isEmpty ? "-" : pg.description) forms=\(pg.forms.map(\.name).joined(separator: ",")) reply=\(pg.replyFormat == nil ? "default" : "custom")") }
            } else {
                lines.append("portal hidden")
            }
            if let e = ui.error { lines.append("error \(e)") }
            return lines.joined(separator: "\n")
        }

        switch sub {
        case "open":
            app.go(.settings(.asks))
            await ui.load(app)
            await settle()
            return state()
        case "state":
            await ui.load(app)
            return state()
        case "new":
            guard f.count >= 2, let team = ws.team(forKey: f[1].uppercased()) else { return "error usage: askmail new <name>|<TEAM>|<template|->" }
            ui.newName = f[0]; ui.newTeam = team.id
            ui.newTemplate = f.count > 2 && f[2] != "-" ? AskEmailRules.templates(team: team.id, in: Array(ws.templates.values)).first { $0.name.lowercased() == f[2].lowercased() }?.id : nil
            guard await ui.create(app) != nil else { return "error \(ui.error ?? "")" }
            return state()
        case "expand", "collapse":
            guard let c = address(rest) else { return "error unknown address" }
            if sub == "expand" { ui.expanded.insert(c.channelId) } else { ui.expanded.remove(c.channelId) }
            await settle()
            return "\(sub)ed \(c.name)"
        case "guide":
            ui.guideOpen = rest == "none" ? nil : rest
            await settle()
            return "guide \(rest)"
        case "set":
            guard f.count == 3, let c = address(f[0]) else { return "error usage: askmail set <name>|<key>|<value>" }
            var fields: [String: Any] = [:]
            switch f[1] {
            case "team": guard let t = ws.team(forKey: f[2].uppercased()) else { return "error unknown team" }; fields["team_id"] = t.id
            case "template":
                if f[2] == "-" { fields["template_id"] = NSNull() } else {
                    guard let team = c.teamId, let t = AskEmailRules.templates(team: team, in: Array(ws.templates.values)).first(where: { $0.name.lowercased() == f[2].lowercased() }) else { return "error not a standard template of the team" }
                    fields["template_id"] = t.id
                }
            case "sync": fields["sync_replies"] = f[2] == "on"
            case "customers": fields["customer_requests"] = f[2] == "on"
            case "sender": fields["sender_address"] = f[2]
            case "forwarding": fields["forwarding_address"] = f[2]
            default: return "error unknown key \(f[1])"
            }
            guard await ui.update(app, c.channelId, fields) != nil else { return "error \(ui.error ?? "")" }
            return state()
        case "reply", "reply-text":
            guard f.count == 3, let c = address(f[0]), AskEmailRules.replyKinds.contains(where: { $0.key == f[1] }) else { return "error usage: askmail \(sub) <name>|<kind>|<value>" }
            ui.expanded.insert(c.channelId)
            let value: Any = sub == "reply" ? ["enabled": f[2] == "on"] : ["text": f[2].replacingOccurrences(of: "\\n", with: "\n")]
            guard await ui.update(app, c.channelId, ["auto_replies": [f[1]: value]]) != nil else { return "error \(ui.error ?? "")" }
            return state()
        case "verify":
            guard let c = address(rest) else { return "error unknown address" }
            guard await ui.verifySender(app, c) else { return "error \(ui.error ?? "no sender address")" }
            return state()
        case "scroll":
            switch rest {
            case "email": app.settingsScrollTarget = "asks-email"
            case "portal": app.settingsScrollTarget = "asks-portal"
            case "saml": app.settingsScrollTarget = "asks-portal-saml"
            case "domain": app.settingsScrollTarget = "asks-portal-domain"
            case _ where rest.hasPrefix("sender ") || rest.hasPrefix("replies ") || rest.hasPrefix("name ") || rest.hasPrefix("delete "):
                let parts = rest.split(separator: " ", maxSplits: 1).map(String.init)
                guard let c = address(parts[1]) else { return "error unknown address" }
                app.settingsScrollTarget = "asks-email-\(parts[0])-" + c.channelId
            default:
                guard let c = address(rest) else { return "error unknown target" }
                app.settingsScrollTarget = "asks-email-" + c.channelId
            }
            await settle()
            return "scrolled \(rest)"
        case "page-new":
            guard await ui.createPage(app, name: rest) != nil else { return "error \(ui.error ?? "")" }
            return state()
        case "page-forms":
            guard f.count == 2, let p = page(f[0]) else { return "error usage: askmail page-forms <page>|<templates>" }
            let names = f[1].split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces).lowercased() }
            let ids = names.compactMap { n in ws.templates.values.first { $0.name.lowercased() == n && $0.teamId != nil }?.id }
            guard ids.count == names.count else { return "error unknown template among \(f[1])" }
            ui.pageOpen.insert(p.id)
            guard await ui.updatePage(app, p.id, ["template_ids": ids]) != nil else { return "error \(ui.error ?? "")" }
            return state()
        case "page-reply":
            guard f.count == 2, let p = page(f[0]) else { return "error usage: askmail page-reply <page>|<text>" }
            guard await ui.updatePage(app, p.id, ["reply_format": f[1].replacingOccurrences(of: "\\n", with: "\n")]) != nil else { return "error \(ui.error ?? "")" }
            return state()
        case "rename":
            guard f.count == 2, let c = address(f[0]) else { return "error usage: askmail rename <name>|<new name>" }
            ui.expanded.insert(c.channelId)
            ui.nameDrafts[c.channelId] = f[1]
            guard await ui.rename(app, c) else { return "error \(ui.error ?? "")" }
            return state()
        case "delete-ask":
            guard let c = address(rest) else { return "error unknown address" }
            ui.confirmingDelete = c.channelId
            await settle()
            return "confirming delete of \(c.name)"
        case "delete":
            guard let c = address(rest) else { return "error unknown address" }
            guard await ui.delete(app, c.channelId) else { return "error \(ui.error ?? "")" }
            return state()
        case "page-edit", "page-draft":
            guard f.count == 4, let p = page(f[0]) else { return "error usage: askmail \(sub) <page>|<name>|<description>|<address>" }
            ui.pageOpen.insert(p.id)
            ui.pageNameDrafts[p.id] = f[1]; ui.pageDescriptionDrafts[p.id] = f[2]; ui.pageSlugDrafts[p.id] = f[3]
            if sub == "page-draft" { await settle(); return "drafted \(p.name)" }
            guard await ui.savePage(app, p) else { return "error \(ui.error ?? "")" }
            return state()
        case "page-move":
            guard f.count == 2, let p = page(f[0]), ["up", "down"].contains(f[1]) else { return "error usage: askmail page-move <page>|up|down" }
            guard await ui.movePage(app, p.id, by: f[1] == "up" ? -1 : 1) else { return "error \(ui.error ?? "can't move \(f[1])")" }
            return state()
        case "page-open":
            guard let p = page(rest) else { return "error unknown page" }
            ui.pageOpen.insert(p.id)
            await settle()
            return "opened \(p.name)"
        case "portal":
            guard f.count == 2, ["domain", "sender"].contains(f[0]) else { return "error usage: askmail portal <domain|sender>|<value>" }
            if f[0] == "domain" { ui.domainDraft = f[1] } else { ui.portalSenderDraft = f[1] }
            guard await ui.updatePortal(app, [f[0] == "domain" ? "domain" : "sender_address": f[1]]) else { return "error \(ui.error ?? "")" }
            return state()
        case "portal-metadata":
            guard let xml = try? String(contentsOfFile: rest, encoding: .utf8) else { return "error cannot read \(rest)" }
            guard await ui.updatePortal(app, ["metadata_xml": xml]) else { return "error \(ui.error ?? "")" }
            return state()
        case "portal-verify":
            guard await ui.verifyDomain(app) else { return "error \(ui.error ?? "")" }
            return state() + "\nnotice \(ui.notice ?? "-")"
        case "thread":
            let newest = ws.asks.values.max { $0.createdAt < $1.createdAt }?.issueId
            guard let i = rest == "last" ? newest.flatMap({ ws.issues[$0] }) : ws.issues.values.first(where: { ws.identifier($0).lowercased() == rest.lowercased() }) else { return "error unknown issue" }
            app.open(i.id)
            await settle()
            let ask = ws.ask(forIssue: i.id)
            let comments = ws.comments.values.filter { $0.issueId == i.id }.sorted { $0.createdAt < $1.createdAt }
            return comments.map { c in
                let who = APIAccessRules.byline(ws.author(c.userId, agent: c.agentId)?.signature, c.createdAs)
                return "\(c.parentId == nil ? "root" : "  reply")\(AskThreadRules.isSyncedThread(c, ask: ask) ? " [synced email]" : "") \(who): \(c.body.prefix(60).replacingOccurrences(of: "\n", with: " "))"
            }.joined(separator: "\n") + "\nstate \(ws.states[i.stateId]?.name ?? "-")"
        default:
            return "error unknown askmail command \(sub)"
        }
    }
}
#endif
