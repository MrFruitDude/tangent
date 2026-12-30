import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
import UniformTypeIdentifiers
#endif

// Customers and customer requests: the customers list, a customer's page (its issues and
// projects), the requests section on an issue, a project's Requests tab, and the sheets that add
// a request, create a customer and change the workspace's customer settings. Shared by the Mac and
// iOS apps; the rules are in server/src/customers.rs and TangentKit's Customers.swift.

/// Customer page state that is not synced.
@MainActor @Observable
final class CustomerUI {
    static let shared = CustomerUI()

    var search = ""
    var ordering: CustomerOrdering = .name
    var creating = false
    var settingsOpen = false
    enum SettingsTab: String { case general, sources, attributes }
    var settingsTab = SettingsTab.general
    var attributeConnections: [String] = []
    var attributeReport: Row = [:]
    var attributeFields: [String] = []
    var attributeError: String?
    var refreshingAttributes = false

    func readAttributes(_ app: AppModel, refresh: Bool = false) async {
        if refreshingAttributes { return }
        if refresh { refreshingAttributes = true }
        defer { if refresh { refreshingAttributes = false } }
        let mapping = app.workspace.customerSettings?.mapping
        do {
            let reply = try await app.sync.customerAttributeStatus(refresh: refresh)
            guard !Task.isCancelled, mapping == app.workspace.customerSettings?.mapping else { return }
            if !refresh {
                attributeConnections = reply["connected"]?.array?.compactMap(\.string) ?? []
            }
            let result = refresh ? reply : reply["last"]?.object ?? [:]
            if !refresh && refreshingAttributes { return }
            guard result.isEmpty || result["source"]?.string == mapping?.source else { return }
            attributeReport = result
            if let fields = result["fields"]?.array { attributeFields = fields.compactMap(\.string) }
            attributeError = result["error"]?.string
        } catch {
            if !Task.isCancelled { attributeError = error.localizedDescription }
        }
    }

    func setMapping(_ ws: Workspace, _ mapping: CustomerAttributeMapping) {
        if mapping.source != ws.customerSettings?.mapping.source { attributeFields = [] }
        attributeReport = [:]
        attributeError = nil
        ws.setCustomerAttributeMapping(mapping)
    }
    /// The open "Add request" sheet.
    var draft: RequestDraft?
    /// The customer whose "Merge into…" picker is open.
    var mergingId: String?
    /// The request whose "Edit request" sheet is open (CUST-08).
    var editing: RequestEdit?
    /// A logo upload under way or its error.
    var logoStatus: String?
    /// The last CSV export (IMP-05): its text and where it was written.
    var lastCSV: String?
    var lastCSVPath: String?
    var lastError: String?

    /// What a new request is attached to. A customer page draft (no target) can pick an issue
    /// or make a new one in the default team.
    struct RequestDraft: Identifiable, Equatable {
        var id = UUID()
        var customerId: String?
        var issueId: String?
        var projectId: String?
        var body = ""
        var requesterName = ""
        var requesterEmail = ""
        var sourceURL = ""
        var important = false
        /// A customer-page draft with no issue picked: the title of the issue to create.
        var newIssueTitle = ""
    }

    /// The fields of a request being edited.
    struct RequestEdit: Identifiable, Equatable {
        var id: String
        var customerId: String
        var body: String
        var requesterName: String
        var requesterEmail: String
        var sourceURL: String
    }

    func startEdit(_ r: CustomerRequest) {
        editing = RequestEdit(id: r.id, customerId: r.customerId, body: r.body, requesterName: r.requesterName ?? "",
                              requesterEmail: r.requesterEmail ?? "", sourceURL: r.sourceURL ?? "")
    }

    /// Saves the edit sheet; returns why it was refused, or nil.
    @discardableResult
    func saveEdit(_ ws: Workspace) -> String? {
        guard let e = editing else { return "no request open" }
        let error = ws.editCustomerRequest(e.id, body: e.body, sourceURL: e.sourceURL, requesterName: e.requesterName,
                                           requesterEmail: e.requesterEmail, customerId: e.customerId)
        if error == nil || error == "Nothing changed." { editing = nil; return nil }
        return error
    }

    /// Uploads an image (PNG, JPEG, GIF or WebP) through `/api/files` and makes it the logo.
    func uploadLogo(_ app: AppModel, customerId: String, data: Data, filename: String) async {
        guard let type = CustomerLogoUpload.contentType(for: filename) else { logoStatus = "Logos are PNG, JPEG, GIF or WebP images."; return }
        do {
            let file = try await app.sync.upload(data, filename: filename, contentType: type)
            app.workspace.setCustomerLogo(customerId, url: file.url)
            logoStatus = nil
        } catch { logoStatus = "Couldn't upload the logo." }
    }

    #if os(macOS)
    func chooseLogo(_ app: AppModel, customerId: String) {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .gif, .webP]
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url, let data = try? Data(contentsOf: url) else { return }
        Task { await uploadLogo(app, customerId: customerId, data: data, filename: url.lastPathComponent) }
    }
    #endif

    func startRequest(customerId: String? = nil, issueId: String? = nil, projectId: String? = nil) {
        draft = RequestDraft(customerId: customerId, issueId: issueId, projectId: projectId)
    }

    /// Saves the open draft; nil when something is missing (returns why).
    @discardableResult
    func submit(_ ws: Workspace) -> String? {
        guard let d = draft else { return "no request open" }
        guard let customer = d.customerId, ws.customers[customer] != nil else { return "pick a customer" }
        if d.issueId == nil && d.projectId == nil {
            let title = d.newIssueTitle.trimmingCharacters(in: .whitespaces)
            guard !title.isEmpty else { return "pick an issue or name a new one" }
            ws.createIssueWithRequest(customerId: customer, title: title, body: d.body, important: d.important, sourceURL: d.sourceURL,
                                      requesterName: d.requesterName, requesterEmail: d.requesterEmail)
        } else {
            ws.addCustomerRequest(customerId: customer, issueId: d.issueId, projectId: d.projectId, body: d.body, sourceURL: d.sourceURL,
                                  requesterName: d.requesterName, requesterEmail: d.requesterEmail, important: d.important)
        }
        draft = nil
        return nil
    }

    /// Exports requests as CSV (IMP-05). It asks where to save; an
    /// automated run (or iOS) writes to a temporary folder (TangentKit `CustomerCSVExport`).
    func exportCSV(_ app: AppModel, issue: String? = nil, project: String? = nil, customer: String? = nil, name: String) async {
        do {
            let csv = try await app.sync.customerRequestsCSV(issue: issue, project: project, customer: customer)
            lastCSV = csv
            lastError = nil
            #if os(macOS)
            let canAsk = true
            #else
            let canAsk = false
            #endif
            switch CustomerCSVExport.destination(name: name, automated: AppModel.automated, canAsk: canAsk) {
            case .file(let url):
                try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                try csv.write(to: url, atomically: true, encoding: .utf8)
                lastCSVPath = url.path
            case .ask(let fileName):
                #if os(macOS)
                let panel = NSSavePanel()
                panel.nameFieldStringValue = fileName
                panel.allowedContentTypes = [.commaSeparatedText]
                let done: (NSApplication.ModalResponse) -> Void = { [weak self] r in
                    guard r == .OK, let url = panel.url else { return }
                    do { try csv.write(to: url, atomically: true, encoding: .utf8); self?.lastCSVPath = url.path }
                    catch { self?.lastError = "\(error)" }
                }
                if let window = NSApp.keyWindow ?? NSApp.mainWindow { panel.beginSheetModal(for: window, completionHandler: done) } else { panel.begin(completionHandler: done) }
                #endif
            }
        } catch {
            lastError = "\(error)"
        }
    }
}

// MARK: Small pieces

/// A customer's mark: the uploaded logo, else its initials on a square tinted from its id
/// (TangentKit `Customer.logoHue`: the same everywhere, whatever the name or list order).
struct CustomerLogo: View {
    let customer: Customer?
    var size: CGFloat = 18
    @State private var loaded = 0

    var body: some View {
        let _ = loaded
        let name = customer?.name ?? "?"
        Group {
            if let url = customer?.logoURL, let image = MediaCache.shared.image(url) {
                #if os(macOS)
                Image(nsImage: image).resizable().scaledToFill()
                #else
                Image(uiImage: image).resizable().scaledToFill()
                #endif
            } else {
                Text(customer?.initials ?? "?")
                    .font(.inter(size * 0.42, .semibold)).foregroundStyle(.white)
                    .frame(width: size, height: size)
                    .background(Color(hue: customer?.logoHue ?? 0, saturation: 0.45, brightness: 0.62))
            }
        }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: size * 0.25))
        .accessibilityLabel(name)
        .onReceive(NotificationCenter.default.publisher(for: MediaCache.didLoad)) { n in
            if let url = customer?.logoURL, n.object as? String == url { loaded += 1 }
        }
    }
}

/// The important flag: a small triangle, filled when the customer marked the request important.
struct ImportantMark: View {
    let on: Bool
    var size: CGFloat = 12
    var body: some View {
        Image(systemName: on ? "exclamationmark.triangle.fill" : "exclamationmark.triangle")
            .font(.system(size: size, weight: .semibold))
            .foregroundStyle(on ? Color(hexString: "#F2994A") : Color.cText3)
            .accessibilityLabel(on ? "Important" : "Not important")
    }
}

struct CustomerAttributeDot: View {
    let attribute: CustomerAttribute?
    var body: some View {
        Circle().fill(attribute.map { Color(hexString: $0.color) } ?? Color.cText3.opacity(0.4)).frame(width: 8, height: 8)
    }
}

// MARK: Customers list

struct CustomersPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = CustomerUI.shared
        @Bindable var bui = ui
        let list = ws.customersEnabled ? ws.customerList(search: ui.search, ordering: ui.ordering) : []
        VStack(spacing: 0) {
            PageBar {
                Text("Customers").font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                if ws.customersEnabled {
                    Text("\(ws.customers.count)").font(.inter(13)).foregroundStyle(Color.cText3)
                    HStack(spacing: 6) {
                        Glyph(name: "search", size: 13).foregroundStyle(Color.cText3)
                        TextField("Search customers", text: $bui.search).textFieldStyle(.plain).font(.inter(13)).frame(width: 200)
                    }
                    .padding(.horizontal, 8).frame(height: 28)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                    .padding(.leading, 10)
                }
            } trailing: {
                if ws.customersEnabled {
                    Menu {
                        ForEach(CustomerOrdering.allCases, id: \.self) { o in
                            Button { ui.ordering = o } label: { if o == ui.ordering { Label(o.title, systemImage: "checkmark") } else { Text(o.title) } }
                        }
                    } label: { RoundFaceGlyph(glyph: "sliders-horizontal") }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("Ordering: \(ui.ordering.title)")
                }
                if ws.me?.isAdmin == true {
                    Button { ui.settingsTab = .general; ui.settingsOpen = true } label: { RoundFaceGlyph(glyph: "settings") }.buttonStyle(.plain).help("Customer settings")
                }
                if ws.customersEnabled {
                    BarButton(title: "New customer", glyph: "plus") { ui.creating = true }
                }
            }
            if !ws.customersEnabled {
                PageEmpty(glyph: "building-2", title: "Customer requests are off",
                          detail: ws.me?.isAdmin == true ? "Track which customers ask for what. Turn customer requests on for the workspace."
                              : "Customer requests link feedback from the people you serve to issues and projects. An admin can turn them on.",
                          art: .glyph("building-2"), actionTitle: ws.me?.isAdmin == true ? "Turn on customer requests" : nil) { ws.updateCustomerSettings(["enabled": .bool(true)]) }
            } else if list.isEmpty {
                PageEmpty(glyph: "building-2", title: ui.search.isEmpty ? "No customers yet" : "No customers match",
                          detail: "Customers are the organizations you serve. Link their requests to issues and projects to see who asked for what.",
                          art: ui.search.isEmpty ? .glyph("building-2") : .filtered, actionTitle: "New customer") { ui.creating = true }
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        CustomerListHeader()
                        ForEach(list) { CustomerListRow(customer: $0) }
                    }
                }
            }
        }
        .sheet(isPresented: $bui.creating) { NewCustomerSheet { ui.creating = false }.environment(app) }
        .sheet(isPresented: $bui.settingsOpen) { CustomerSettingsSheet { ui.settingsOpen = false }.environment(app) }
    }
}

struct CustomerListHeader: View {
    var body: some View {
        HStack(spacing: 12) {
            Text("Name").frame(maxWidth: .infinity, alignment: .leading)
            Text("Requests").frame(width: 70, alignment: .leading)
            Text("Tier").frame(width: 90, alignment: .leading)
            Text("Status").frame(width: 90, alignment: .leading)
            Text("Revenue").frame(width: 100, alignment: .leading)
            Text("Size").frame(width: 60, alignment: .leading)
            Text("Owner").frame(width: 120, alignment: .leading)
        }
        .font(.inter(12)).foregroundStyle(Color.cText3)
        .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 32)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

struct CustomerListRow: View {
    @Environment(AppModel.self) private var app
    let customer: Customer

    var body: some View {
        let c = customer
        let ws = app.workspace
        PageRow(height: Tokens.rowHeight, action: { app.go(.customer(c.id)) }) {
            HStack(spacing: 10) {
                CustomerLogo(customer: c, size: 20)
                Text(c.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                Text(c.domains.joined(separator: ", ")).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text("\(ws.requestCount(c.id))").font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 70, alignment: .leading)
            attribute(ws.customerTier(c.tierId)).frame(width: 90, alignment: .leading)
            attribute(ws.customerStatus(c.statusId)).frame(width: 90, alignment: .leading)
            Text(ws.revenueText(c.revenue) ?? "—").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1).frame(width: 100, alignment: .leading)
            Text(c.size.map { Workspace.compactNumber($0) } ?? "—").font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 60, alignment: .leading)
            HStack(spacing: 6) {
                Avatar(user: c.ownerId.flatMap { ws.users[$0] }, size: 16)
                Text(c.ownerId.flatMap { ws.users[$0]?.name } ?? "—").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            .frame(width: 120, alignment: .leading)
        }
    }

    @ViewBuilder private func attribute(_ a: CustomerAttribute?) -> some View {
        if let a {
            HStack(spacing: 6) { CustomerAttributeDot(attribute: a); Text(a.name).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1) }
        } else {
            Text("—").font(.inter(12.5)).foregroundStyle(Color.cText3)
        }
    }
}

// MARK: Customer page

struct CustomerPage: View {
    @Environment(AppModel.self) private var app
    let customerId: String

    var body: some View {
        let ws = app.workspace
        let ui = CustomerUI.shared
        if let c = ws.customers[customerId] {
            VStack(spacing: 0) {
                PageBar {
                    // The breadcrumb and the title below already name the customer.
                    Text("\(ws.requestCount(c.id)) requests").font(.inter(13)).foregroundStyle(Color.cText3)
                } trailing: {
                    CustomerPageDisplayMenu()
                    BarButton(title: ws.isFollowingCustomer(c.id) ? "Following" : "Follow", glyph: "bell") { ws.toggleFollowCustomer(c.id) }
                    CustomerActionsMenu(customer: c)
                    BarButton(title: "Add request", glyph: "plus") { ui.startRequest(customerId: c.id) }
                }
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        CustomerProperties(customer: c).padding(.horizontal, Tokens.pageEdge).padding(.vertical, 14)
                        let groups = ws.customerIssueSections(c.id, display: ws.customerPageDisplay)
                        let projects = ws.customerProjects(c.id)
                        if groups.isEmpty && projects.isEmpty {
                            PageEmpty(glyph: "building-2", title: "No requests yet",
                                      detail: "Add a request to link what \(c.name) asked for to an issue or a project.",
                                      actionTitle: "Add request") { ui.startRequest(customerId: c.id) }
                                .frame(height: 260)
                        }
                        ForEach(groups) { g in
                            if ws.customerPageDisplay.grouping != .none { PageSectionHeader(title: g.title, count: g.issues.count, band: true) }
                            ForEach(g.issues) { CustomerIssueRow(issue: $0, customerId: c.id) }
                        }
                        if !projects.isEmpty {
                            PageSectionHeader(title: "Projects", count: projects.count, band: true)
                            ForEach(projects) { CustomerProjectRow(project: $0, customerId: c.id) }
                        }
                    }
                }
            }
        } else {
            PageEmpty(glyph: "building-2", title: "Customer not found", detail: "It was deleted or merged into another customer.")
        }
    }
}

/// Domains, external IDs, tier, status, revenue, size and owner, each editable.
struct CustomerProperties: View {
    @Environment(AppModel.self) private var app
    let customer: Customer
    @State private var domains = ""
    @State private var name = ""
    @State private var externalIds = ""

    var body: some View {
        let c = customer
        let ws = app.workspace
        let ui = CustomerUI.shared
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                CustomerLogo(customer: c, size: 44)
                VStack(alignment: .leading, spacing: 4) {
                    TextField("Customer name", text: $name).textFieldStyle(.plain).font(.inter(20, .semibold)).foregroundStyle(Color.cText)
                        .onSubmit { if !ws.renameCustomer(c.id, name) { name = c.name } }
                        .disabled(!ws.canEditCustomerField("name"))
                    HStack(spacing: 8) {
                        #if os(macOS)
                        Button(c.logoURL == nil ? "Upload logo" : "Change logo") { ui.chooseLogo(app, customerId: c.id) }
                            .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                        #endif
                        if c.logoURL != nil {
                            Button("Remove logo") { ws.setCustomerLogo(c.id, url: nil) }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                        }
                        if let s = ui.logoStatus { Text(s).font(.inter(12)).foregroundStyle(Color(hexString: "#E5484D")) }
                    }
                }
            }
            HStack(spacing: 8) {
                Glyph(name: "link", size: 13).foregroundStyle(Color.cText3)
                TextField("Domains, separated by commas", text: $domains).textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText2)
                    .onSubmit { ws.setCustomerDomains(c.id, domains) }
                    .disabled(!ws.canEditCustomerField("domains"))
            }
            HStack(spacing: 8) {
                Glyph(name: "tag", size: 13).foregroundStyle(Color.cText3)
                TextField("External IDs, separated by commas", text: $externalIds).textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText2)
                    .onSubmit { ws.setCustomerExternalIds(c.id, externalIds) }
            }
            HStack(spacing: 6) {
                attributeMenu("Tier", ws.customerTiers, c.tierId) { ws.updateCustomer(c.id, ["tier_id": .from($0)]) }
                    .disabled(!ws.canEditCustomerField("tier_id"))
                attributeMenu("Status", ws.customerStatuses, c.statusId) { ws.updateCustomer(c.id, ["status_id": .from($0)]) }
                    .disabled(!ws.canEditCustomerField("status_id"))
                // "$240K ARR" and "1.2K" as the list shows them; editing shows the plain number
                // and takes "240K" or "1.2M" too. Each chip is as wide as its value.
                ReleaseChipField(title: "Revenue", value: c.revenue.map(String.init) ?? "", placeholder: "—",
                                 suffix: ws.customerSettings?.revenueSuffix ?? "ARR",
                                 display: { Int($0).map { "$" + Workspace.compactNumber($0) } ?? $0 }, clears: true) {
                    ws.updateCustomer(c.id, ["revenue": .from(Workspace.parseCompactNumber($0))])
                }
                .disabled(!ws.canEditCustomerField("revenue"))
                ReleaseChipField(title: "Size", value: c.size.map(String.init) ?? "", placeholder: "—",
                                 display: { Int($0).map(Workspace.compactNumber) ?? $0 }, clears: true) {
                    ws.updateCustomer(c.id, ["size": .from(Workspace.parseCompactNumber($0))])
                }
                .disabled(!ws.canEditCustomerField("size"))
                Menu {
                    Button("No owner") { ws.updateCustomer(c.id, ["owner_id": .null]) }
                    Divider()
                    ForEach(ws.sortedUsers.filter { !$0.isGuest }) { u in
                        Button { ws.updateCustomer(c.id, ["owner_id": .string(u.id)]) } label: { if u.id == c.ownerId { Label(u.name, systemImage: "checkmark") } else { Text(u.name) } }
                    }
                } label: {
                    Chip { Avatar(user: c.ownerId.flatMap { ws.users[$0] }, size: 16); Text(c.ownerId.flatMap { ws.users[$0]?.name } ?? "Owner") }
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("Owner")
                .disabled(!ws.canEditCustomerField("owner_id"))
            }
            if let mapping = ws.customerSettings?.mapping, mapping.active {
                Label("Managed by \(mapping.source.capitalized)", systemImage: "arrow.triangle.2.circlepath")
                    .font(.inter(12)).foregroundStyle(Color.cText3)
            }
        }
        .onAppear(perform: load)
        .onChange(of: c) { load() }
    }

    private func load() {
        domains = customer.domains.joined(separator: ", ")
        name = customer.name
        externalIds = customer.externalIds.joined(separator: ", ")
    }

    static func list(_ s: String) -> [String] { Customer.list(s) }

    private func attributeMenu(_ title: String, _ options: [CustomerAttribute], _ current: String?, pick: @escaping (String?) -> Void) -> some View {
        let now = options.first { $0.id == current }
        return Menu {
            Button("No \(title.lowercased())") { pick(nil) }
            Divider()
            ForEach(options) { o in
                Button { pick(o.id) } label: { if o.id == current { Label(o.name, systemImage: "checkmark") } else { Text(o.name) } }
            }
        } label: {
            Chip { CustomerAttributeDot(attribute: now); Text(now?.name ?? title) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help(title)
    }
}

struct CustomerActionsMenu: View {
    @Environment(AppModel.self) private var app
    let customer: Customer

    var body: some View {
        let ws = app.workspace
        let ui = CustomerUI.shared
        Menu {
            Button("Export customer requests as CSV") { Task { await ui.exportCSV(app, customer: customer.id, name: customer.name) } }
            Button(ws.favorite(.customer, customer.id) == nil ? "Add to favorites" : "Remove from favorites") { ws.toggleFavorite(.customer, customer.id) }
            Menu("Merge into…") {
                ForEach(ws.sortedCustomers.filter { $0.id != customer.id }) { other in
                    Button(other.name) { ws.mergeCustomer(customer.id, into: other.id); app.go(.customer(other.id)) }
                }
            }
            Divider()
            Button("Delete customer", role: .destructive) { ws.deleteCustomer(customer.id); app.go(.customers) }
        } label: { RoundFaceGlyph(glyph: "ellipsis") }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("More")
    }
}

/// An issue the customer asked for: status, identifier, title, the latest quote and how many
/// requests it has (from this customer, and in all).
struct CustomerIssueRow: View {
    @Environment(AppModel.self) private var app
    let issue: Issue
    let customerId: String

    var body: some View {
        let ws = app.workspace
        let all = ws.requests(onIssue: issue.id)
        let mine = all.filter { $0.customerId == customerId }
        PageRow(height: Tokens.rowHeight, action: { app.open(issue.id) }) {
            PriorityIcon(priority: issue.priority, size: 14)
            Text(ws.identifier(issue)).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 64, alignment: .leading)
            StatusIcon(state: ws.states[issue.stateId], size: 14)
            VStack(alignment: .leading, spacing: 2) {
                Text(issue.title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                if let q = mine.first?.body, !q.isEmpty {
                    Text("“" + Workspace.plainText(q) + "”").font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if mine.contains(where: \.important) { ImportantMark(on: true) }
            Text("\(all.count) \(all.count == 1 ? "request" : "requests")").font(.inter(12.5)).foregroundStyle(Color.cText2)
        }
    }
}

struct CustomerProjectRow: View {
    @Environment(AppModel.self) private var app
    let project: Project
    let customerId: String

    var body: some View {
        let ws = app.workspace
        let mine = ws.requests(onProject: project.id).filter { $0.customerId == customerId }
        PageRow(height: Tokens.rowHeight, action: { app.go(.project(project.id)); app.projectTab = .requests }) {
            ProjectStatusIcon(status: project.status)
            VStack(alignment: .leading, spacing: 2) {
                Text(project.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                if let q = mine.first?.body, !q.isEmpty {
                    Text("“" + Workspace.plainText(q) + "”").font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if mine.contains(where: \.important) { ImportantMark(on: true) }
            Text(project.status.title).font(.inter(12.5)).foregroundStyle(Color.cText2)
        }
    }
}

// MARK: Requests on an issue or a project

/// One request: the customer, the important flag, who asked and when, the quote and its source.
struct CustomerRequestRow: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let request: CustomerRequest

    var body: some View {
        let r = request
        let ws = app.workspace
        let c = ws.customers[r.customerId]
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                CustomerLogo(customer: c, size: 18)
                Button { app.go(.customer(r.customerId)) } label: {
                    Text(c?.name ?? "Customer").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                }
                .buttonStyle(.plain)
                if let tier = ws.customerTier(c?.tierId) { Text(tier.name).font(.inter(11.5)).foregroundStyle(Color.cText3) }
                Button { ws.toggleImportant(r.id) } label: { ImportantMark(on: r.important) }
                    .buttonStyle(.plain).help(r.important ? "Marked as important" : "Mark as important")
                Spacer(minLength: 8)
                Text([r.requesterName, DateText.relative(r.createdAt)].compactMap { $0 }.joined(separator: " · "))
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                if let s = r.sourceURL, let url = URL(string: s) {
                    Button { openURL(url) } label: { Glyph(name: "link", size: 13).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain).help(s)
                }
                Menu {
                    Button("Edit request…") { CustomerUI.shared.startEdit(r) }
                    Button(r.important ? "Remove important flag" : "Mark as important") { ws.toggleImportant(r.id) }
                    Button("Delete request", role: .destructive) { ws.deleteCustomerRequest(r.id) }
                } label: { Glyph(name: "ellipsis", size: 13).foregroundStyle(Color.cText3) }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            if !r.body.isEmpty {
                // The quote is Markdown with media: drawn by the comment renderer.
                MarkdownEditor(text: .constant(r.body), placeholder: "", size: 13, editable: false)
                    .padding(.leading, 10)
                    .overlay(alignment: .leading) { Rectangle().fill(Color.cBorderStrong).frame(width: 2) }
                    .padding(.leading, 26)
            }
        }
        .padding(10)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// The issue's customer section: its requests and "Add request" (also ⌃R).
struct CustomerRequestsSection: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        let list = ws.requests(onIssue: issueId)
        if ws.customersEnabled && (!list.isEmpty || ws.issues[issueId]?.archivedAt == nil) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    // The issue detail's section heads ("Sub-issues", "Relations") are 12.5 medium.
                    Text("Customer requests").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    if !list.isEmpty { Text("\(list.count)").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                    Spacer()
                    if ws.issues[issueId]?.archivedAt == nil {
                        Button { CustomerUI.shared.startRequest(issueId: issueId) } label: {
                            HStack(spacing: 4) { Glyph(name: "plus", size: 12); Text("Add request").font(.inter(12.5)) }.foregroundStyle(Color.cText3)
                        }
                        .buttonStyle(.plain).help("Add customer request (⌃R)")
                    }
                }
                ForEach(list) { CustomerRequestRow(request: $0) }
            }
            .padding(.top, 22)
        }
    }
}

/// A project's Requests tab (shown once a request exists).
struct ProjectRequestsPage: View {
    @Environment(AppModel.self) private var app
    let projectId: String

    var body: some View {
        let ws = app.workspace
        let own = ws.requests(onProject: projectId)
        let issueRequests = ws.issues.values.filter { $0.projectId == projectId }.flatMap { ws.requests(onIssue: $0.id) }
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("\(own.count) on the project · \(issueRequests.count) on its issues · \(ws.customers(ofProject: projectId).count) customers")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3)
                    Spacer()
                    BarButton(title: "Export CSV", glyph: "download") {
                        Task { await CustomerUI.shared.exportCSV(app, project: projectId, name: ws.projects[projectId]?.name ?? "Project") }
                    }
                    BarButton(title: "Add request", glyph: "plus") { CustomerUI.shared.startRequest(projectId: projectId) }
                }
                ForEach(own) { CustomerRequestRow(request: $0) }
                if !issueRequests.isEmpty {
                    Text("On issues in this project").font(.inter(13, .medium)).foregroundStyle(Color.cText2).padding(.top, 12)
                    ForEach(issueRequests.sorted { $0.createdAt > $1.createdAt }) { r in
                        VStack(alignment: .leading, spacing: 4) {
                            if let i = r.issueId.flatMap({ ws.issues[$0] }) {
                                Button { app.open(i.id) } label: {
                                    Text("\(ws.identifier(i)) \(i.title)").font(.inter(12)).foregroundStyle(Color.cText3)
                                }.buttonStyle(.plain)
                            }
                            CustomerRequestRow(request: r)
                        }
                    }
                }
            }
            .padding(.horizontal, 56).padding(.vertical, 28)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }
}

// MARK: Sheets

/// "Add request": the customer (or a new issue from a customer page), the quote, who asked,
/// where it came from and whether it is important.
struct AddCustomerRequestSheet: View {
    @Environment(AppModel.self) private var app
    let onClose: () -> Void
    @State private var error: String?

    var body: some View {
        let ws = app.workspace
        let ui = CustomerUI.shared
        @Bindable var bui = ui
        if bui.draft != nil {
            let d = Binding(get: { bui.draft ?? .init() }, set: { bui.draft = $0 })
            VStack(alignment: .leading, spacing: 12) {
                Text("Add customer request").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                if let i = d.wrappedValue.issueId.flatMap({ ws.issues[$0] }) {
                    Text("On \(ws.identifier(i)) \(i.title)").font(.inter(12.5)).foregroundStyle(Color.cText3)
                } else if let p = d.wrappedValue.projectId.flatMap({ ws.projects[$0] }) {
                    Text("On the project \(p.name)").font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
                Picker("Customer", selection: d.customerId) {
                    Text("Pick a customer").tag(String?.none)
                    ForEach(ws.sortedCustomers) { Text($0.name).tag(Optional($0.id)) }
                }
                if d.wrappedValue.issueId == nil && d.wrappedValue.projectId == nil {
                    Picker("Issue", selection: d.issueId) {
                        Text("A new issue").tag(String?.none)
                        ForEach(ws.issues.values.sorted { $0.updatedAt > $1.updatedAt }.prefix(200)) { Text("\(ws.identifier($0)) \($0.title)").tag(Optional($0.id)) }
                    }
                    if d.wrappedValue.issueId == nil {
                        TextField("New issue title (goes to \(ws.requestTeam.flatMap { ws.teams[$0]?.name } ?? "your team"))", text: d.newIssueTitle)
                            .textFieldStyle(.roundedBorder)
                    }
                }
                Text("What they asked for").font(.inter(12.5)).foregroundStyle(Color.cText3)
                TextEditor(text: d.body).font(.inter(13)).frame(minHeight: 90)
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                HStack {
                    TextField("Requester name", text: d.requesterName).textFieldStyle(.roundedBorder)
                    TextField("Requester email", text: d.requesterEmail).textFieldStyle(.roundedBorder)
                }
                TextField("Source link (https://…)", text: d.sourceURL).textFieldStyle(.roundedBorder)
                Toggle("Important to this customer", isOn: d.important)
                if let error { Text(error).font(.inter(12)).foregroundStyle(.red) }
                HStack {
                    Spacer()
                    Button("Cancel") { ui.draft = nil; onClose() }
                    Button("Add request") {
                        error = ui.submit(ws)
                        if error == nil { onClose() }
                    }
                    .keyboardShortcut(.defaultAction)
                }
            }
            .padding(20).frame(width: 520)
        }
    }
}

/// "Edit request": the quote (Markdown, with media), who asked, the source and the customer.
struct EditCustomerRequestSheet: View {
    @Environment(AppModel.self) private var app
    @State private var error: String?

    var body: some View {
        let ws = app.workspace
        let ui = CustomerUI.shared
        @Bindable var bui = ui
        if bui.editing != nil {
            let e = Binding(get: { bui.editing ?? .init(id: "", customerId: "", body: "", requesterName: "", requesterEmail: "", sourceURL: "") },
                            set: { bui.editing = $0 })
            VStack(alignment: .leading, spacing: 12) {
                Text("Edit customer request").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Picker("Customer", selection: e.customerId) {
                    ForEach(ws.sortedCustomers) { Text($0.name).tag($0.id) }
                }
                Text("What they asked for").font(.inter(12.5)).foregroundStyle(Color.cText3)
                MarkdownEditor(text: e.body, placeholder: "The customer's words…", size: 13, name: "customer-request-edit")
                    .frame(minHeight: 90, maxHeight: 220)
                    .padding(8)
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                HStack {
                    TextField("Requester name", text: e.requesterName).textFieldStyle(.roundedBorder)
                    TextField("Requester email", text: e.requesterEmail).textFieldStyle(.roundedBorder)
                }
                TextField("Source link (https://…)", text: e.sourceURL).textFieldStyle(.roundedBorder)
                if let error { Text(error).font(.inter(12)).foregroundStyle(.red) }
                HStack {
                    Spacer()
                    Button("Cancel") { ui.editing = nil }
                    Button("Save") { error = ui.saveEdit(ws) }.keyboardShortcut(.defaultAction)
                }
            }
            .padding(20).frame(width: 520)
        }
    }
}

/// The customer page's Display options: grouping and ordering, kept per person (CUST-03).
struct CustomerPageDisplayMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let d = ws.customerPageDisplay
        Menu {
            Picker("Grouping", selection: Binding(get: { d.grouping }, set: { var n = d; n.grouping = $0; ws.setCustomerPageDisplay(n) })) {
                ForEach(CustomerPageGrouping.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            Picker("Ordering", selection: Binding(get: { d.ordering }, set: { var n = d; n.ordering = $0; ws.setCustomerPageDisplay(n) })) {
                ForEach(CustomerPageOrdering.allCases, id: \.self) { Text($0.title).tag($0) }
            }
        } label: { RoundFaceGlyph(glyph: "sliders-horizontal") }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Display: \(d.grouping.title), ordered by \(d.ordering.title.lowercased())")
    }
}

struct NewCustomerSheet: View {
    @Environment(AppModel.self) private var app
    let onClose: () -> Void
    @State private var name = ""
    @State private var domains = ""
    @State private var externalIds = ""
    @State private var revenue = ""
    @State private var size = ""
    @State private var tierId: String?
    @State private var statusId: String?

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 12) {
            Text("New customer").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            TextField("Name", text: $name).textFieldStyle(.roundedBorder)
            TextField("Domains, separated by commas (acme.com)", text: $domains).textFieldStyle(.roundedBorder)
            TextField("External IDs, separated by commas", text: $externalIds).textFieldStyle(.roundedBorder)
            HStack {
                TextField("Revenue (\(ws.customerSettings?.revenueSuffix ?? "ARR"))", text: $revenue).textFieldStyle(.roundedBorder)
                    .disabled(!ws.canEditCustomerField("revenue"))
                TextField("Size (employees)", text: $size).textFieldStyle(.roundedBorder)
                    .disabled(!ws.canEditCustomerField("size"))
            }
            HStack {
                Picker("Tier", selection: $tierId) {
                    Text("No tier").tag(String?.none)
                    ForEach(ws.customerTiers) { Text($0.name).tag(Optional($0.id)) }
                }
                .disabled(!ws.canEditCustomerField("tier_id"))
                Picker("Status", selection: $statusId) {
                    Text("No status").tag(String?.none)
                    ForEach(ws.customerStatuses) { Text($0.name).tag(Optional($0.id)) }
                }.disabled(!ws.canEditCustomerField("status_id"))
            }
            HStack {
                Spacer()
                Button("Cancel", action: onClose)
                Button("Create customer") {
                    let id = ws.createCustomer(name: name.trimmingCharacters(in: .whitespaces), domains: CustomerProperties.list(domains),
                                               externalIds: CustomerProperties.list(externalIds), revenue: Int(revenue.filter(\.isNumber)),
                                               size: Int(size.filter(\.isNumber)), tierId: tierId, statusId: statusId)
                    onClose()
                    app.go(.customer(id))
                }
                .keyboardShortcut(.defaultAction)
                .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(20).frame(width: 460)
    }
}

/// Admins: the switch, revenue unit, the team for issues made from customer pages, excluded
/// domains and addresses, and the tiers and statuses customers can have.
struct CustomerSettingsSheet: View {
    @Environment(AppModel.self) private var app
    let onClose: () -> Void
    @State private var domains = ""
    @State private var emails = ""
    @State private var savedDomains = ""
    @State private var savedEmails = ""
    @State private var newTier = ""
    @State private var newStatus = ""

    var body: some View {
        let s = app.workspace.customerSettings
        @Bindable var ui = CustomerUI.shared
        VStack(alignment: .leading, spacing: 12) {
            Text("Customer requests").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            Picker("Customer settings", selection: $ui.settingsTab) {
                Text("General").tag(CustomerUI.SettingsTab.general)
                Text("Sources").tag(CustomerUI.SettingsTab.sources)
                Text("Attributes").tag(CustomerUI.SettingsTab.attributes)
            }.pickerStyle(.segmented).labelsHidden()
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    switch ui.settingsTab {
                    case .general: generalSettings
                    case .sources: sourceSettings
                    case .attributes: CustomerMappingSettings()
                    }
                }
                .padding(2)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            #if os(macOS)
            .frame(height: 438)
            #endif
            HStack {
                Spacer()
                Button("Done", action: onClose)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        #if os(macOS)
        .frame(width: 520)
        #endif
        .onAppear {
            domains = (s?.excludedDomains ?? []).joined(separator: ", ")
            emails = (s?.excludedEmails ?? []).joined(separator: ", ")
            savedDomains = domains
            savedEmails = emails
        }
        .onDisappear { saveExclusions() }
    }

    // A Sources-only visit must leave other admins' exclusion edits intact.
    private func saveExclusions() {
        var fields: Row = [:]
        if domains != savedDomains {
            fields["excluded_domains"] = .array(CustomerProperties.list(domains).map(JSON.string))
            savedDomains = domains
        }
        if emails != savedEmails {
            fields["excluded_emails"] = .array(CustomerProperties.list(emails).map(JSON.string))
            savedEmails = emails
        }
        app.workspace.updateCustomerSettings(fields)
    }

    @ViewBuilder private var generalSettings: some View {
        let ws = app.workspace
        let s = ws.customerSettings
        Toggle("Customer requests on", isOn: Binding(get: { s?.enabled ?? false }, set: { ws.updateCustomerSettings(["enabled": .bool($0)]) }))
        Picker("Revenue", selection: Binding(get: { s?.revenueUnit ?? "annual" }, set: { ws.updateCustomerSettings(["revenue_unit": .string($0)]) })) {
            Text("Annual (ARR)").tag("annual")
            Text("Monthly (MRR)").tag("monthly")
        }
        Picker("Default team for new issues", selection: Binding(get: { s?.defaultTeamId }, set: { ws.updateCustomerSettings(["default_team_id": .from($0)]) })) {
            Text("The creator's team").tag(String?.none)
            ForEach(ws.sortedTeams) { Text($0.name).tag(Optional($0.id)) }
        }
        Text("Excluded domains (never create or match customers)").font(.inter(12.5)).foregroundStyle(Color.cText3)
        TextField("gmail.com, outlook.com", text: $domains, axis: .vertical).textFieldStyle(.roundedBorder)
            .onSubmit { saveExclusions() }
        Text("Excluded email addresses").font(.inter(12.5)).foregroundStyle(Color.cText3)
        TextField("bot@example.com", text: $emails, axis: .vertical).textFieldStyle(.roundedBorder)
            .onSubmit { saveExclusions() }
        HStack(alignment: .top, spacing: 18) {
            attributeList("Tiers", "customer_tiers", ws.customerTiers, $newTier)
            attributeList("Statuses", "customer_statuses", ws.customerStatuses, $newStatus)
        }
    }

    @ViewBuilder private var sourceSettings: some View {
        let ws = app.workspace
        Text("Create customer requests automatically").font(.inter(13, .medium)).foregroundStyle(Color.cText)
        Text(ws.customersEnabled
             ? "Attach feedback from these sources when an issue is created or linked. For email, also enable customer requests on the intake address."
             : "Turn on customer requests in General to resume automatic collection.")
            .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
        VStack(spacing: 0) {
            ForEach(CustomerRequestSource.allCases, id: \.self) { source in
                if source != CustomerRequestSource.allCases.first { Divider() }
                Toggle(isOn: Binding(get: { ws.customerSettings?.usesSource(source) ?? false },
                                     set: { ws.setCustomerSource(source, enabled: $0) })) {
                    Text(source.title).font(.inter(13)).foregroundStyle(Color.cText)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .toggleStyle(.tangentSwitch)
                #if os(macOS)
                .controlSize(.small)
                #endif
                .padding(.vertical, 6)
                .disabled(!ws.customersEnabled)
            }
        }
        .padding(.horizontal, 12)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func attributeList(_ title: String, _ entity: String, _ list: [CustomerAttribute], _ new: Binding<String>) -> some View {
        let ws = app.workspace
        return VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            ForEach(list) { a in
                HStack(spacing: 6) {
                    CustomerAttributeDot(attribute: a)
                    Text(a.name).font(.inter(13))
                    Spacer()
                    Button { ws.deleteCustomerAttribute(entity, id: a.id) } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
                }
            }
            TextField("Add \(title.lowercased().dropLast())…", text: new).textFieldStyle(.roundedBorder)
                .onSubmit {
                    let n = new.wrappedValue.trimmingCharacters(in: .whitespaces)
                    if !n.isEmpty { ws.createCustomerAttribute(entity, name: n, color: "#95A2B3"); new.wrappedValue = "" }
                }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Hosts the "Add request" sheet wherever the app is (issue, project, customer page, ⌃R).
struct CustomerRequestSheetHost: ViewModifier {
    @Environment(AppModel.self) private var app

    func body(content: Content) -> some View {
        let ui = CustomerUI.shared
        content.sheet(item: Binding(get: { ui.draft }, set: { ui.draft = $0 })) { _ in
            AddCustomerRequestSheet { ui.draft = nil }.environment(app)
        }
        .sheet(item: Binding(get: { ui.editing }, set: { ui.editing = $0 })) { _ in
            EditCustomerRequestSheet().environment(app)
        }
    }
}

extension AppModel {
    /// ⌃R: add a customer request to the open or focused issue, the open project, or from the
    /// open customer page. False when there is nothing to add it to.
    @discardableResult
    func startCustomerRequest() -> Bool {
        guard workspace.customersEnabled else { return false }
        let ui = CustomerUI.shared
        if let id = openIssueId ?? (targetIssueIds.count == 1 ? targetIssueIds[0] : nil) { ui.startRequest(issueId: id); return true }
        switch destination {
        case .project(let id): ui.startRequest(projectId: id); return true
        case .customer(let id): ui.startRequest(customerId: id); return true
        default: return false
        }
    }
}

// MARK: Command menu

extension CommandPalette {
    /// Customers in the command menu: go to the list, create one, add a request, export requests.
    var customerCommands: [Item] {
        let ws = app.workspace
        guard ws.customersEnabled else { return [] }
        var items: [Item] = [
            Item(id: "go-customers", title: "Go to customers", shortcut: Shortcuts.chord(.goCustomers)?.label, icon: icon("building.2")) { app.go(.customers); return true },
            Item(id: "new-customer", title: "Create new customer", icon: icon("plus")) { app.go(.customers); CustomerUI.shared.creating = true; return true },
        ]
        let hasTarget = app.openIssueId != nil || app.targetIssueIds.count == 1 || { if case .project = app.destination { true } else if case .customer = app.destination { true } else { false } }()
        if hasTarget {
            items.append(Item(id: "add-customer-request", title: "Add customer request", shortcut: Shortcuts.label("customer-request"), icon: icon("text.bubble")) {
                app.startCustomerRequest(); return true
            })
        }
        // Export the requests of the open issue, project or customer (IMP-05).
        let export: (issue: String?, project: String?, customer: String?, name: String)? = {
            if let id = app.openIssueId ?? (app.targetIssueIds.count == 1 ? app.targetIssueIds[0] : nil), let i = ws.issues[id] { return (id, nil, nil, ws.identifier(i)) }
            switch app.destination {
            case .project(let id): return (nil, id, nil, ws.projects[id]?.name ?? "Project")
            case .customer(let id): return (nil, nil, id, ws.customers[id]?.name ?? "Customer")
            default: return nil
            }
        }()
        if let e = export {
            items.append(Item(id: "export-customer-requests", title: "Export customer requests as CSV", icon: icon("square.and.arrow.down")) {
                Task { await CustomerUI.shared.exportCSV(app, issue: e.issue, project: e.project, customer: e.customer, name: e.name) }
                return true
            })
        }
        return items
    }
}

private struct CustomerMappingSettings: View {
    @Environment(AppModel.self) private var app
    private var ui: CustomerUI { CustomerUI.shared }
    private var ws: Workspace { app.workspace }
    private var mapping: CustomerAttributeMapping { ws.customerSettings?.mapping ?? CustomerAttributeMapping() }

    var body: some View {
        let source = mapping.source
        VStack(alignment: .leading, spacing: 12) {
            Picker("Data source", selection: Binding(get: { source }, set: {
                ui.setMapping(ws, CustomerAttributeMapping(source: $0))
            })) {
                Text("None").tag("none")
                ForEach(CustomerAttributeMapping.sources, id: \.self) { vendor in
                    Text(vendor.capitalized).tag(vendor)
                        .disabled(!ui.attributeConnections.contains(vendor) && vendor != source)
                }
            }.disabled(ui.refreshingAttributes || !ws.customersEnabled)
            if !ws.customersEnabled {
                hint("Turn on customer requests in General to sync attributes.")
            } else if !mapping.active {
                hint("Manage customers here or through the API. Choose a connected source to sync company names, domains and selected attributes every 15 minutes.")
                if ui.attributeConnections.isEmpty {
                    hint("Connect Intercom, Zendesk, Front or Salesforce in Settings › Advanced › Other services.")
                }
            } else {
                hint("Name and domains sync automatically every 15 minutes. Map owner to a member’s email and revenue to the workspace’s revenue period.")
                VStack(spacing: 0) {
                    ForEach(CustomerAttributeMapping.attributes, id: \.self) { key in
                        if key != "owner" { Divider() }
                        fieldRow(key)
                    }
                }
                .padding(.horizontal, 12)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
                .disabled(ui.refreshingAttributes)
                Toggle("Allow manual edits to unmapped attributes", isOn: Binding(get: { mapping.allowManual }, set: {
                    var m = mapping
                    m.allowManual = $0
                    ui.setMapping(ws, m)
                })).disabled(ui.refreshingAttributes)
                HStack {
                    Button(ui.refreshingAttributes ? "Refreshing…" : "Refresh now") {
                        Task { await ui.readAttributes(app, refresh: true) }
                    }.disabled(ui.refreshingAttributes)
                    if let n = ui.attributeReport["matched"]?.int {
                        hint("\(n) matched · \(ui.attributeReport["changed"]?.int ?? 0) updated")
                        if let time = ui.attributeReport["at"]?.double {
                            Spacer()
                            let date = Date(timeIntervalSince1970: time / 1000)
                            Text(date.formatted(date: .omitted, time: .standard)).font(.inter(12.5)).foregroundStyle(Color.cText2)
                                .help("Last refresh at " + date.formatted(date: .abbreviated, time: .standard))
                                .accessibilityLabel("Last refresh at " + date.formatted(date: .abbreviated, time: .standard))
                        }
                    } else if ui.attributeError == nil {
                        hint("Refresh to load available fields.")
                    }
                }
                if let missing = ui.attributeReport["missing"]?.array, !missing.isEmpty {
                    hint("Fields not found: " + missing.compactMap(\.string).joined(separator: ", "))
                }
                let conflicts = ui.attributeReport["conflicts"]?.int ?? 0
                let invalid = ui.attributeReport["invalid"]?.int ?? 0
                if conflicts + invalid > 0 {
                    hint("Skipped \(conflicts) conflicting matches and \(invalid) invalid values.")
                }
            }
            if let error = ui.attributeError {
                Text(error).font(.inter(12.5)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true)
            }
        }
        .font(.inter(13))
        .onDisappear {
            ui.attributeFields = []
            ui.attributeConnections = []
            ui.attributeReport = [:]
            ui.attributeError = nil
        }
        .task(id: mapping) {
            repeat {
                await ui.readAttributes(app)
                if !mapping.active { return }
                try? await Task.sleep(for: .seconds(5))
            } while !Task.isCancelled
        }
    }

    private func fieldRow(_ key: String) -> some View {
        HStack {
            Text(key.capitalized).foregroundStyle(Color.cText)
            Spacer()
            let current = mapping.fields[key] ?? ""
            Picker(key.capitalized, selection: Binding(get: { current }, set: { value in
                var m = mapping
                m.fields[key] = value.isEmpty ? nil : value
                ui.setMapping(ws, m)
            })) {
                Text("Not mapped").tag("")
                if !current.isEmpty && !ui.attributeFields.contains(current) { Text(current).tag(current) }
                ForEach(ui.attributeFields, id: \.self) { field in Text(field).tag(field) }
            }.labelsHidden().frame(maxWidth: 265)
        }.padding(.vertical, 7)
    }

    private func hint(_ text: String) -> some View {
        Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
    }
}
