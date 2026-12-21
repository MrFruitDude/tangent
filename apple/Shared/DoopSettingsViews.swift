import SwiftUI
import TangentKit

/// The Doop setting as last loaded, and the host draft. Settings and automation share it
/// (`server/src/doop.rs`, docs/integrations/doop.md).
@MainActor @Observable
final class DoopUI {
    static let shared = DoopUI()
    var state: DoopState?
    var draft = ""
    var status: String?
    var busy = false

    func load(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do {
            let s = try await DoopState.fetch(c)
            state = s
            app.applyDoopHosts(s.hosts)
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't load the Doop servers."
        }
    }

    private func save(_ app: AppModel, _ hosts: [String]?, done: String) async -> Bool {
        guard let c = app.sync.config else { return false }
        busy = true
        defer { busy = false }
        do {
            let s = try await DoopState.save(c, hosts: hosts)
            state = s
            app.applyDoopHosts(s.hosts)
            status = done
            return true
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't save the Doop servers."
            return false
        }
    }

    @discardableResult
    func add(_ app: AppModel) async -> Bool {
        guard let s = state else { return false }
        switch DoopState.adding(draft, to: s.hosts) {
        case .failure(let p):
            status = p.message
            return false
        case .success(let hosts):
            let added = hosts.last ?? ""
            let ok = await save(app, hosts, done: "Added \(added). Its canvas and frame links now show previews.")
            if ok { draft = "" }
            return ok
        }
    }

    @discardableResult
    func remove(_ app: AppModel, _ host: String) async -> Bool {
        guard let s = state else { return false }
        return await save(app, s.hosts.filter { $0 != host }, done: "Removed \(host).")
    }

    @discardableResult
    func restoreDefault(_ app: AppModel) async -> Bool {
        await save(app, nil, done: "Back to \(DoopLinks.defaultHosts.joined(separator: ", ")).")
    }
}

/// Settings › Integrations › Doop: whether a Doop agent is installed (the app registered from
/// one of the Doop servers, matched by its redirect host) and the list of Doop servers whose
/// canvas and frame links preview.
struct DoopSettingsSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = DoopUI.shared
        Group {
            if let s = ui.state {
                SettingsSection(title: "Doop", detail: "Doop is an open-source design canvas. Delegate an issue to Doop and it designs it on a canvas, then posts the result in the issue. A link to a Doop canvas or frame on a line of its own shows a preview of the design.") {
                    agentRow(s)
                    ForEach(Array(s.hosts.enumerated()), id: \.element) { i, host in
                        SettingsRow(label: host, detail: hostDetail(host, s), last: !s.editable && i == s.hosts.count - 1) {
                            if s.editable {
                                Button("Remove") { Task { await ui.remove(app, host) } }
                                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                                    .disabled(ui.busy)
                            }
                        }
                    }
                    if s.hosts.isEmpty {
                        SettingsRow(label: "No Doop servers", detail: "Doop links show as plain links.", last: !s.editable) { EmptyView() }
                    }
                    if s.editable { addForm(s) }
                }
            }
        }
        .id("integrations-doop")
        .task(id: "\(app.workspace.meId ?? "")|\(app.sync.config?.url.absoluteString ?? "")") { await ui.load(app) }
    }

    @ViewBuilder private func agentRow(_ s: DoopState) -> some View {
        let installed = s.installedApp != nil
        let registered = !(s.apps ?? []).isEmpty
        SettingsRow(label: installed ? "Doop agent installed" : (registered ? "Doop agent registered" : "Doop agent not installed"),
                    detail: installed || registered ? s.appSummary : "Register Doop as an OAuth app with its server's callback address, then install it from Doop. See docs/integrations/doop.md.") {
            Text(installed ? "Installed" : (registered ? "Not installed" : "Not set up"))
                .font(.inter(11.5, .medium))
                .foregroundStyle(installed ? Color.green : Color.cText3)
                .padding(.horizontal, 8).frame(height: 20)
                .background((installed ? Color.green.opacity(0.12) : Color.cHover), in: Capsule())
        }
    }

    private func hostDetail(_ host: String, _ s: DoopState) -> String {
        if host.contains("*") { return "Any team server matching this pattern" }
        if s.defaultHosts.contains(host) { return "Doop's hosted server" }
        if host.hasPrefix("http://") { return "Over plain http (a local network)" }
        return "A Doop server"
    }

    @ViewBuilder private func addForm(_ s: DoopState) -> some View {
        @Bindable var ui = DoopUI.shared
        VStack(alignment: .leading, spacing: 8) {
            Text("Add a Doop server").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            HStack(spacing: 8) {
                TextField("doop.example.com or *-doop.example.com", text: $ui.draft)
                    .textFieldStyle(.plain).font(.inter(13))
                    .padding(.horizontal, 9).frame(width: 320, height: 28)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    .onSubmit { Task { await ui.add(app) } }
                Button(ui.busy ? "Saving…" : "Add") { Task { await ui.add(app) } }.controlSize(.small).disabled(ui.busy)
                if s.hosts != s.defaultHosts {
                    Button("Restore default") { Task { await ui.restoreDefault(app) } }.controlSize(.small).disabled(ui.busy)
                }
            }
            Text("Use * in the first part of a host for a family of servers, such as the team servers Doop's launch flow creates.")
                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            if let st = ui.status { Text(st).font(.inter(12)).foregroundStyle(Color.cText3) }
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
    }
}
