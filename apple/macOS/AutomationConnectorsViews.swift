import SwiftUI
import TangentKit

// MCP connectors on an automation (AUTO-23 to AUTO-25): which connectors a run may call with
// its owner's account, which of their tools (Manage tools…), and which calls skip approval.
// The editor only changes `capabilities.connectors`; the server checks the owner's accounts when
// it is saved and gates every call when a run makes it.

struct AutomationConnectorsEditor: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord

    var body: some View {
        let ui = AutomationsUI.shared
        let model = ConnectorsModel.shared
        let attached = ui.draft.capabilities.connectors
        VStack(alignment: .leading, spacing: 0) {
            if !model.state.policy.enabled, model.loaded {
                Text("MCP connectors are switched off for this workspace.").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(12)
            } else if attached.isEmpty {
                Text("No connectors. Add one to let runs use tools from another service with your account.").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(12)
            }
            ForEach(attached) { a in AttachedConnectorRow(attachment: a) }
            if model.state.policy.enabled {
                let mine = AutomationConnectorRules.attachable(model.state, attached: attached)
                Menu {
                    if mine.isEmpty { Text("Connect a connector in Settings › Agent personalization first") }
                    ForEach(mine) { k in Button(k.name) { AutomationConnectorRules.attach(k.id) } }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "plus").font(.system(size: 11, weight: .medium))
                        Text("Add connector").font(.inter(12.5, .medium))
                    }
                    .foregroundStyle(Color.cText2)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .padding(.horizontal, 12).frame(height: 36)
            }
            Text("Runs use your own connection to each service (the person who set it up). Saving it as a template doesn't carry the connection over.")
                .font(.inter(11.5)).foregroundStyle(Color.cText3).padding(.horizontal, 12).padding(.bottom, 10).fixedSize(horizontal: false, vertical: true)
        }
        .task { if !model.loaded { await model.load(app) } }
    }
}

@MainActor enum AutomationConnectorRules {
    /// Connectors I have connected and the automation doesn't use yet.
    static func attachable(_ s: ConnectorsState, attached: [AutomationConnector]) -> [MCPConnector] {
        s.connectors.filter { k in k.account?.status == "connected" && k.allowed && !attached.contains { $0.id == k.id } }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    static func attach(_ id: String) {
        let ui = AutomationsUI.shared
        guard !ui.draft.capabilities.connectors.contains(where: { $0.id == id }) else { return }
        ui.draft.capabilities.connectors.append(AutomationConnector(id: id))
    }

    static func update(_ id: String, _ change: (inout AutomationConnector) -> Void) {
        let ui = AutomationsUI.shared
        guard let i = ui.draft.capabilities.connectors.firstIndex(where: { $0.id == id }) else { return }
        change(&ui.draft.capabilities.connectors[i])
    }

    static func detach(_ id: String) {
        AutomationsUI.shared.draft.capabilities.connectors.removeAll { $0.id == id }
    }
}

/// One attached connector: its tools summary, the ⋯ menu (Manage tools…, Remove) and, when
/// managing tools, each tool with Use and Always approved.
struct AttachedConnectorRow: View {
    let attachment: AutomationConnector
    @State private var managing = false

    var body: some View {
        let model = ConnectorsModel.shared
        let k = model.state.connectors.first { $0.id == attachment.id }
        let tools = k?.account?.tools ?? []
        let all = tools.map(\.name)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                ConnectorMark(name: k?.name ?? "?", size: 22)
                VStack(alignment: .leading, spacing: 1) {
                    Text(k?.name ?? "Unavailable connector").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text(k?.account == nil ? "Not connected with your account" : attachment.summary(toolCount: tools.count)).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer()
                Menu {
                    Button("Manage tools…") { managing.toggle() }
                    Divider()
                    Button("Remove", role: .destructive) { AutomationConnectorRules.detach(attachment.id) }
                } label: {
                    Image(systemName: "ellipsis").font(.system(size: 12)).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            .padding(.horizontal, 12).padding(.vertical, 8)
            if managing || AutomationConnectorsUI.shared.managing == attachment.id {
                VStack(alignment: .leading, spacing: 6) {
                    Toggle("Automatically approve all tool calls", isOn: Binding(get: { attachment.autoApprove }, set: { on in AutomationConnectorRules.update(attachment.id) { $0.autoApprove = on } }))
                        .toggleStyle(.tangentSwitch).controlSize(.small).font(.inter(12.5))
                    Text("Choosing tools decides what runs may use; approval only decides whether a call waits for your OK. It grants nothing extra in the service.")
                        .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    ForEach(tools) { t in
                        HStack(spacing: 10) {
                            Toggle(t.displayName, isOn: Binding(get: { attachment.uses(t.name) }, set: { on in AutomationConnectorRules.update(attachment.id) { $0.setUses(t.name, on, all: all) } }))
                                .toggleStyle(.checkbox).font(.inter(12.5))
                            Spacer()
                            if attachment.uses(t.name) {
                                Toggle("Always approved", isOn: Binding(get: { attachment.alwaysApproved(t.name) }, set: { on in AutomationConnectorRules.update(attachment.id) { $0.setAlwaysApproved(t.name, on) } }))
                                    .toggleStyle(.tangentSwitch).controlSize(.mini).font(.inter(11.5)).disabled(attachment.autoApprove)
                            }
                        }
                    }
                }
                .padding(10).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                .padding(.horizontal, 12).padding(.bottom, 10)
            }
        }
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// Which attachment's tools are open (the automation port opens it without the menu).
@MainActor @Observable final class AutomationConnectorsUI {
    static let shared = AutomationConnectorsUI()
    var managing: String?
}

/// A connector call a run waits on: what it would send, and Approve / Deny for whom it runs as.
struct RunApprovalBar: View {
    @Environment(AppModel.self) private var app
    let run: AutomationRun
    let step: AutomationStep

    var body: some View {
        let mayDecide = run.runAs == app.workspace.meId
        VStack(alignment: .leading, spacing: 6) {
            if let a = step.args { Text(a).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(3) }
            HStack(spacing: 8) {
                if mayDecide, let id = step.approvalId {
                    BarButton(title: "Approve", prominent: true) { Task { await decide(id, true) } }.fixedSize()
                    BarButton(title: "Deny") { Task { await decide(id, false) } }.fixedSize()
                } else {
                    Text("Waiting for the person this automation runs as to approve it.").font(.inter(12)).foregroundStyle(Color.cText3)
                }
            }
            if let e = ConnectorsModel.shared.error { Text(e).font(.inter(12)).foregroundStyle(Color.red) }
        }
        .padding(10).background(Color(hexString: "#C27A1A").opacity(0.08), in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color(hexString: "#C27A1A").opacity(0.35), lineWidth: 1))
        .padding(.leading, 20)
    }

    private func decide(_ approval: String, _ approve: Bool) async {
        _ = await ConnectorsModel.shared.decide(app, run: run.id, approval: approval, approve: approve)
    }
}
