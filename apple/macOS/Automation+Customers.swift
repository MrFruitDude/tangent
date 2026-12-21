#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Customers and customer requests, driven through the calls the pages, sheets and menus make
/// (CustomerViews.swift). One verb, `cust <sub> <args>`:
///
///     cust preferences general|sources|attributes|close      open, switch or dismiss the settings sheet
///     cust source <key>|on or off                 change automatic requests for one source
///     cust settings                               the settings row as the replica holds it
///     cust setting <key>|<value>                  the settings sheet: enabled on|off, unit annual|monthly,
///                                                 team <KEY|none>, domains <a,b>, emails <a,b>
///     cust list [search]                          the customers list as shown (search, ordering): name, domains, requests, tier, status, revenue, size, owner
///     cust order name|revenue|size|requests|created   the list's ordering menu
///     cust new <name>|<domains>|<revenue>|<size>|<tier>|<status>   "New customer", Create
///     cust set <name>|<field>|<value>             a property on the page: tier, status, revenue, size, owner, domains
///     cust open <name>                            the customer's page; prints its groups
///     cust page                                   the customers list page
///     cust issue <KEY-n>                          opens the issue (its customer requests section)
///     cust draft                                  ⌃R: opens "Add request" for whatever is open; prints the draft
///     cust fill <customer>|<quote>|<requester>|<email>|<source>|<important yes|no>|<new issue title>
///                                                 fills the open draft's fields
///     cust submit                                 the sheet's "Add request"
///     cust request <target>|<customer>|<quote>|<requester>|<important>   draft + fill + submit in one;
///                                                 target: TNG-3, project:<name> or customer:<name>
///     cust requests <target>                      requests on an issue, project or customer (as the sections show them)
///     cust important <target>|<n>                 the request row's triangle (toggles); n from 1, newest first
///     cust follow <name>                          the page's Follow button (toggles)
///     cust favorite <name>                        "Add to favorites" (toggles)
///     cust merge <source>|<target>                "Merge into…" on the source's page
///     cust delete <name>                          "Delete customer"
///     cust export <target>                        "Export customer requests as CSV"; prints the path and the CSV
///     cust inbox                                  my customer alerts as the inbox reads them
///     cust display <grouping>|<ordering>          the page's Display menu (grouping: status, priority, assignee, team,
///                                                 project, none; ordering: requests, priority, updated, created); prints the groups
///     cust rename <name>|<new name>               the page's name field
///     cust ids <name>|<a,b>                       the page's External IDs field
///     cust logo <name>|<png path>|<filename>      "Upload logo" with that file's bytes (filename defaults to the path's)
///     cust logo-remove <name>                     "Remove logo"
///     cust edit <target>|<n>|<customer>|<quote>|<requester>|<email>|<source>   "Edit request…" on the nth row, Save
extension Automation {
    func customersVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "cust" else { return nil }
        let ws = app.workspace
        let ui = CustomerUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: cust <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        func settle() async { try? await Task.sleep(for: .milliseconds(300)) }

        func customer(_ name: String) -> Customer? {
            let n = name.trimmingCharacters(in: .whitespaces).lowercased()
            return ws.customers.values.first { $0.name.lowercased() == n || $0.domains.contains(n) }
        }
        func issue(_ ident: String) -> Issue? { ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() } }
        func project(_ name: String) -> Project? { ws.projects.values.first { $0.name.lowercased() == name.lowercased() } }
        func requests(_ target: String) -> [CustomerRequest]? {
            if target.hasPrefix("project:") { return project(String(target.dropFirst(8))).map { ws.requests(onProject: $0.id) } }
            if target.hasPrefix("customer:") { return customer(String(target.dropFirst(9))).map { ws.requests(forCustomer: $0.id) } }
            return issue(target).map { ws.requests(onIssue: $0.id) }
        }
        func describe(_ r: CustomerRequest) -> String {
            let on = r.issueId.flatMap { ws.issues[$0] }.map { ws.identifier($0) } ?? r.projectId.flatMap { ws.projects[$0]?.name } ?? "-"
            return "\(ws.customers[r.customerId]?.name ?? "?") on=\(on) important=\(r.important) requester=\(r.requesterName ?? "-") "
                + "source=\(r.sourceURL ?? "-") quote=\(r.body.replacingOccurrences(of: "\n", with: "⏎"))"
        }
        func line(_ c: Customer) -> String {
            "\(c.name) domains=[\(c.domains.joined(separator: ","))] requests=\(ws.requestCount(c.id)) tier=\(ws.customerTier(c.tierId)?.name ?? "-") "
                + "status=\(ws.customerStatus(c.statusId)?.name ?? "-") revenue=\(ws.revenueText(c.revenue) ?? "-") size=\(c.size.map(String.init) ?? "-") "
                + "owner=\(c.ownerId.flatMap { ws.users[$0]?.name } ?? "-")"
        }
        func draftLine() -> String {
            guard let d = ui.draft else { return "no draft" }
            let on = d.issueId.flatMap { ws.issues[$0] }.map { ws.identifier($0) } ?? d.projectId.flatMap { ws.projects[$0]?.name } ?? "new issue"
            return "draft on=\(on) customer=\(d.customerId.flatMap { ws.customers[$0]?.name } ?? "-") quote=\(d.body) important=\(d.important)"
        }
        func fill(_ p: [String]) -> String? {
            guard ui.draft != nil else { return "error no draft open" }
            if let n = p.first, !n.isEmpty {
                guard let c = customer(n) else { return "error unknown customer '\(n)'" }
                ui.draft?.customerId = c.id
            }
            if p.count > 1 { ui.draft?.body = p[1] }
            if p.count > 2 { ui.draft?.requesterName = p[2] }
            if p.count > 3 { ui.draft?.requesterEmail = p[3] }
            if p.count > 4 { ui.draft?.sourceURL = p[4] }
            if p.count > 5 { ui.draft?.important = ["yes", "true", "1", "important"].contains(p[5].lowercased()) }
            if p.count > 6 { ui.draft?.newIssueTitle = p[6] }
            return nil
        }

        switch sub {
        case "preferences":
            guard ws.me?.isAdmin == true else { return "error admin only" }
            if rest == "close" {
                ui.settingsOpen = false
            } else {
                if !ui.settingsOpen { app.go(.customers); await settle() }
                ui.settingsTab = CustomerUI.SettingsTab(rawValue: rest) ?? .general
                ui.settingsOpen = true
            }
            await settle()
            return "ok"
        case "attribute":
            guard ws.me?.isAdmin == true, let settings = ws.customerSettings, settings.enabled else { return "error admin only" }
            if rest == "refresh" {
                await ui.readAttributes(app, refresh: true)
                if let e = ui.attributeError { return "error \(e)" }
                return "matched=\(ui.attributeReport["matched"]?.int ?? -1) changed=\(ui.attributeReport["changed"]?.int ?? -1)"
            }
            guard f.count == 2 else { return "error usage: cust attribute <source|manual|field>|<value>" }
            var mapping = settings.mapping
            switch f[0] {
            case "source":
                guard f[1] == "none" || ui.attributeConnections.contains(f[1]) else { return "error source not connected" }
                mapping = CustomerAttributeMapping(source: f[1])
            case "manual": mapping.allowManual = f[1] == "on"
            default:
                guard CustomerAttributeMapping.attributes.contains(f[0]), f[1].isEmpty || ui.attributeFields.contains(f[1]) else { return "error unknown field" }
                mapping.fields[f[0]] = f[1].isEmpty ? nil : f[1]
            }
            ui.setMapping(ws, mapping)
            await settle()
            return "ok"
        case "source":
            guard ws.me?.isAdmin == true, ws.customersEnabled, f.count == 2, let key = CustomerRequestSource(rawValue: f[0]), ["on","off"].contains(f[1]) else {
                return "error usage: cust source <source>|on or off"
            }
            ws.setCustomerSource(key, enabled: f[1] == "on")
            await settle()
            return "disabled=" + (ws.customerSettings?.disabledSources.sorted().joined(separator: ",") ?? "")
        case "settings":
            guard let s = ws.customerSettings else { return "no settings (guest or customers never synced)" }
            return "enabled=\(s.enabled) unit=\(s.revenueUnit) team=\(s.defaultTeamId.flatMap { ws.teams[$0]?.key } ?? "-") "
                + "excluded_domains=\(s.excludedDomains.count) [\(s.excludedDomains.prefix(4).joined(separator: ","))…] excluded_emails=[\(s.excludedEmails.joined(separator: ","))] "
                + "tiers=[\(ws.customerTiers.map(\.name).joined(separator: ","))] statuses=[\(ws.customerStatuses.map(\.name).joined(separator: ","))]"
        case "setting":
            guard f.count == 2 else { return "error usage: cust setting <key>|<value>" }
            switch f[0] {
            case "enabled": ws.updateCustomerSettings(["enabled": .bool(f[1] == "on")])
            case "unit": ws.updateCustomerSettings(["revenue_unit": .string(f[1])])
            case "team": ws.updateCustomerSettings(["default_team_id": .from(ws.team(forKey: f[1])?.id)])
            case "domains": ws.updateCustomerSettings(["excluded_domains": .array(CustomerProperties.list(f[1]).map(JSON.string))])
            case "emails": ws.updateCustomerSettings(["excluded_emails": .array(CustomerProperties.list(f[1]).map(JSON.string))])
            default: return "error unknown setting '\(f[0])'"
            }
            await settle()
            return "ok"
        case "page":
            app.go(.customers); await settle()
            return "ok \(ws.customerList(search: ui.search, ordering: ui.ordering).count) customers"
        case "list":
            ui.search = rest
            app.go(.customers); await settle()
            let list = ws.customerList(search: ui.search, ordering: ui.ordering)
            return list.isEmpty ? "none" : list.map(line).joined(separator: "\n")
        case "order":
            guard let o = CustomerOrdering(rawValue: rest) else { return "error ordering name|revenue|size|requests|created" }
            ui.ordering = o
            return ws.customerList(search: ui.search, ordering: o).map(\.name).joined(separator: ", ")
        case "new":
            guard let name = f.first, !name.isEmpty else { return "error usage: cust new <name>|<domains>|…" }
            let tier = f.count > 4 ? ws.customerTiers.first { $0.name.lowercased() == f[4].lowercased() }?.id : nil
            let status = f.count > 5 ? ws.customerStatuses.first { $0.name.lowercased() == f[5].lowercased() }?.id : nil
            let id = ws.createCustomer(name: name, domains: f.count > 1 ? CustomerProperties.list(f[1]) : [], revenue: f.count > 2 ? Int(f[2]) : nil,
                                       size: f.count > 3 ? Int(f[3]) : nil, tierId: tier, statusId: status)
            app.go(.customer(id)); await settle()
            return ws.customers[id].map { "ok " + line($0) } ?? "error refused: \(ws.lastError ?? "?")"
        case "set":
            guard f.count == 3, let c = customer(f[0]) else { return "error usage: cust set <name>|<field>|<value>" }
            guard ws.canEditCustomerField(f[1]) else { return "managed field " + f[1] }
            switch f[1] {
            case "tier": ws.updateCustomer(c.id, ["tier_id": .from(ws.customerTiers.first { $0.name.lowercased() == f[2].lowercased() }?.id)])
            case "status": ws.updateCustomer(c.id, ["status_id": .from(ws.customerStatuses.first { $0.name.lowercased() == f[2].lowercased() }?.id)])
            case "revenue": ws.updateCustomer(c.id, ["revenue": .from(Int(f[2]))])
            case "size": ws.updateCustomer(c.id, ["size": .from(Int(f[2]))])
            case "owner": ws.updateCustomer(c.id, ["owner_id": .from(ws.users.values.first { $0.name.lowercased() == f[2].lowercased() }?.id)])
            case "domains": ws.updateCustomer(c.id, ["domains": .array(CustomerProperties.list(f[2]).map(JSON.string))])
            default: return "error unknown field '\(f[1])'"
            }
            await settle()
            return ws.customers[c.id].map { "ok " + line($0) } ?? "error"
        case "open":
            guard let c = customer(rest) else { return "error unknown customer '\(rest)'" }
            app.go(.customer(c.id)); await settle()
            let groups = ws.customerIssueSections(c.id, display: ws.customerPageDisplay).map { g in "\(g.title): " + g.issues.map { "\(ws.identifier($0))(\(ws.requests(onIssue: $0.id).count))" }.joined(separator: ",") }
            let projects = ws.customerProjects(c.id).map(\.name)
            return "ok \(line(c)) following=\(ws.isFollowingCustomer(c.id)) groups=[\(groups.joined(separator: " | "))] projects=[\(projects.joined(separator: ","))]"
        case "issue":
            // Opens an issue (its detail shows the customer requests section).
            guard let i = issue(rest) else { return "error unknown issue" }
            app.open(i.id); await settle()
            return "ok \(ws.identifier(i)) requests=\(ws.requests(onIssue: i.id).count)"
        case "draft":
            // The ⌃R path: the same handler the key runs.
            let handled = KeyMonitor.handle(key: "r", keyCode: 15, modifiers: .control, app)
            await settle()
            return handled ? draftLine() : "ignored (nothing to add a request to)"
        case "fill":
            if let e = fill(f) { return e }
            return draftLine()
        case "submit":
            if let why = ui.submit(ws) { return "error \(why)" }
            await settle()
            return "ok"
        case "request":
            guard f.count >= 3 else { return "error usage: cust request <target>|<customer>|<quote>|<requester>|<important>" }
            let t = f[0]
            if t.hasPrefix("project:") {
                guard let p = project(String(t.dropFirst(8))) else { return "error unknown project" }
                ui.startRequest(projectId: p.id)
            } else if t.hasPrefix("customer:") {
                guard let c = customer(String(t.dropFirst(9))) else { return "error unknown customer" }
                ui.startRequest(customerId: c.id)
            } else {
                guard let i = issue(t) else { return "error unknown issue '\(t)'" }
                ui.startRequest(issueId: i.id)
            }
            var p = [f[1], f[2], f.count > 3 ? f[3] : "", "", "", f.count > 4 ? f[4] : "no"]
            if f.count > 5 { p.append(f[5]) }
            if let e = fill(p) { ui.draft = nil; return e }
            if let why = ui.submit(ws) { ui.draft = nil; return "error \(why)" }
            await settle()
            return "ok"
        case "requests":
            guard let list = requests(rest) else { return "error unknown target '\(rest)'" }
            return list.isEmpty ? "none" : list.map(describe).joined(separator: "\n")
        case "important":
            guard f.count == 2, let list = requests(f[0]), let n = Int(f[1]), list.indices.contains(n - 1) else { return "error usage: cust important <target>|<n>" }
            ws.toggleImportant(list[n - 1].id)
            await settle()
            return "ok " + (ws.customerRequests[list[n - 1].id].map(describe) ?? "")
        case "follow":
            guard let c = customer(rest) else { return "error unknown customer" }
            ws.toggleFollowCustomer(c.id); await settle()
            return "ok following=\(ws.isFollowingCustomer(c.id))"
        case "favorite":
            guard let c = customer(rest) else { return "error unknown customer" }
            ws.toggleFavorite(.customer, c.id); await settle()
            return "ok favorite=\(ws.favorite(.customer, c.id) != nil)"
        case "merge":
            guard f.count == 2, let a = customer(f[0]), let b = customer(f[1]) else { return "error usage: cust merge <source>|<target>" }
            ws.mergeCustomer(a.id, into: b.id)
            app.go(.customer(b.id))
            try? await Task.sleep(for: .milliseconds(900))
            return "ok source_exists=\(ws.customers[a.id] != nil) " + (ws.customers[b.id].map(line) ?? "")
        case "delete":
            guard let c = customer(rest) else { return "error unknown customer" }
            ws.deleteCustomer(c.id); app.go(.customers); await settle()
            return "ok"
        case "export":
            let t = rest
            if t.hasPrefix("project:") {
                guard let p = project(String(t.dropFirst(8))) else { return "error unknown project" }
                await ui.exportCSV(app, project: p.id, name: p.name)
            } else if t.hasPrefix("customer:") {
                guard let c = customer(String(t.dropFirst(9))) else { return "error unknown customer" }
                await ui.exportCSV(app, customer: c.id, name: c.name)
            } else {
                guard let i = issue(t) else { return "error unknown issue" }
                await ui.exportCSV(app, issue: i.id, name: ws.identifier(i))
            }
            if let e = ui.lastError { return "error \(e)" }
            return "ok \(ui.lastCSVPath ?? "-")\n" + (ui.lastCSV ?? "")
        case "display":
            guard f.count == 2, let g = CustomerPageGrouping(rawValue: f[0]), let o = CustomerPageOrdering(rawValue: f[1]) else {
                return "error usage: cust display <grouping>|<ordering>"
            }
            ws.setCustomerPageDisplay(CustomerPageDisplay(grouping: g, ordering: o)); await settle()
            guard case .customer(let id) = app.destination else { return "ok display=\(g.rawValue)|\(o.rawValue)" }
            let groups = ws.customerIssueSections(id, display: ws.customerPageDisplay).map { s in "\(s.title): " + s.issues.map { ws.identifier($0) }.joined(separator: ",") }
            return "ok display=\(ws.customerPageDisplay.grouping.rawValue)|\(ws.customerPageDisplay.ordering.rawValue) groups=[\(groups.joined(separator: " | "))]"
        case "rename":
            guard f.count == 2, let c = customer(f[0]) else { return "error usage: cust rename <name>|<new name>" }
            let sent = ws.renameCustomer(c.id, f[1]); await settle()
            return "ok sent=\(sent) name=\(ws.customers[c.id]?.name ?? "-") hue=\(String(format: "%.3f", ws.customers[c.id]?.logoHue ?? -1))"
        case "ids":
            guard f.count == 2, let c = customer(f[0]) else { return "error usage: cust ids <name>|<a,b>" }
            let sent = ws.setCustomerExternalIds(c.id, f[1]); await settle()
            return "ok sent=\(sent) ids=\(ws.customers[c.id]?.externalIds.joined(separator: ",") ?? "-")"
        case "logo":
            guard f.count >= 2, let c = customer(f[0]) else { return "error usage: cust logo <name>|<path>[|<filename>]" }
            guard let data = FileManager.default.contents(atPath: f[1]) else { return "error can't read \(f[1])" }
            let name = f.count > 2 ? f[2] : (f[1] as NSString).lastPathComponent
            await ui.uploadLogo(app, customerId: c.id, data: data, filename: name)
            if let e = ui.logoStatus { return "error \(e)" }
            try? await Task.sleep(for: .milliseconds(900))
            return "ok logo=\(ws.customers[c.id]?.logoURL ?? "-")"
        case "logo-remove":
            guard let c = customer(rest) else { return "error unknown customer" }
            ws.setCustomerLogo(c.id, url: nil); await settle()
            return "ok logo=\(ws.customers[c.id]?.logoURL ?? "none")"
        case "edit":
            guard f.count == 7, let list = requests(f[0]), let n = Int(f[1]), n >= 1, n <= list.count else {
                return "error usage: cust edit <target>|<n>|<customer>|<quote>|<requester>|<email>|<source>"
            }
            ui.startEdit(list[n - 1])
            if let c = customer(f[2]) { ui.editing?.customerId = c.id }
            ui.editing?.body = f[3].replacingOccurrences(of: "⏎", with: "\n")
            ui.editing?.requesterName = f[4]; ui.editing?.requesterEmail = f[5]; ui.editing?.sourceURL = f[6]
            if let e = ui.saveEdit(ws) { ui.editing = nil; return "error \(e)" }
            await settle()
            return ws.customerRequests[list[n - 1].id].map { "ok " + describe($0) } ?? "error gone"
        case "inbox":
            let mine = ws.notifications.values.filter { $0.kind.isCustomerKind && $0.deletedAt == nil }.sorted { $0.createdAt > $1.createdAt }
            return mine.isEmpty ? "none" : mine.map { n in
                "\(n.kind.title): \(n.actorId.flatMap { ws.users[$0]?.name } ?? "Someone") \(ws.projectSentence(n) ?? "")"
            }.joined(separator: "\n")
        default:
            return "error unknown cust command '\(sub)'"
        }
    }
}
#endif
