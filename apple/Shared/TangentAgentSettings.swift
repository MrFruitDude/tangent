import SwiftUI
import TangentKit

/// Settings › Tangent Agent. On a Mac: the person's own agents, on their own subscriptions. Then
/// how it should answer, its skills, what holds for everyone here, and API keys last.
struct TangentAgentSettings: View {
    @Environment(AppModel.self) private var app
    @State private var guidance = ""
    @State private var showKeys = false

    var body: some View {
        let model = AgentChatModel.shared
        let admin = app.workspace.me?.isAdmin == true
        VStack(alignment: .leading, spacing: 0) {
            Text("Tangent Agent").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 24)
            if let e = model.error { Text(e).font(.inter(12.5)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true).padding(.bottom, 16) }
            #if os(macOS)
            LocalAgentSections().id("agents")
            #endif
            SettingsSection(title: "Your instructions", detail: "How you like its answers. Only you see this.") {
                GuidanceEditor(name: "guidance-personal", text: $guidance, placeholder: "For example: Be brief. Use bullet points. Write in British English.", editable: true, saved: model.settings.personalGuidance) {
                    Task { await model.saveGuidance(workspace: false, guidance, app) }
                }
            }
            .id("personal-guidance")
            AgentSkillsSection(teamId: nil).id("skills")
            AgentConnectorsSection(teamId: nil).id("mcp-connectors")
            AgentWorkspaceSections()
            if admin { keys.id("api-keys") }
        }
        .task {
            await model.loadSettings(app)
            guidance = model.settings.personalGuidance
            if admin { await AIGatewayModel.shared.load(app) }
        }
        .onChange(of: model.settings.personalGuidance) { _, v in guidance = v }
    }

    /// Kept quiet: a key is for a server that answers by itself, in comments or in Slack.
    private var keys: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { withAnimation(.easeOut(duration: 0.14)) { showKeys.toggle() } } label: {
                HStack(spacing: 6) {
                    Text("API keys").font(.inter(13, .medium))
                    Glyph(name: showKeys ? "chevron-down" : "chevron-right", size: 12)
                }
                .foregroundStyle(Color.cText2).contentShape(Rectangle())
            }
            .buttonStyle(.plain).padding(.bottom, showKeys ? 14 : 32)
            if showKeys {
                if let e = AIGatewayModel.shared.error { Text(e).font(.inter(12.5)).foregroundStyle(Color.red).padding(.bottom, 12) }
                ProviderKeysSection(title: "Pay per use", detail: "Lets the server answer by itself, for example in comments and in Slack. Keys are stored encrypted and never shown again.")
            }
        }
    }
}

#if os(macOS)
/// Connected agents, and the ones that can be added.
private struct LocalAgentSections: View {
    @State private var showAll = false
    /// The agent whose own tools are being pointed out before it is connected.
    @State private var warned: String?

    var body: some View {
        let center = LocalAgentCenter.shared
        let connected = center.prefs.connected.compactMap { LocalAgentKind.named($0) }
        let others = LocalAgentKind.all.filter { !center.prefs.connected.contains($0.id) }
        // The two with a plan most people have, and whatever is installed. The rest is a click away.
        let near = others.filter { $0.confined || center.status($0.id).state != .missing }
        let shown = showAll ? others : near
        VStack(alignment: .leading, spacing: 0) {
            if !connected.isEmpty {
                SettingsSection(title: "Connected") {
                    ForEach(connected) { k in ConnectedAgentRow(kind: k, last: k == connected.last) }
                }
            }
            SettingsSection(title: "Add an agent", detail: connected.isEmpty ? "The agent runs on this Mac, on a plan you already pay for. It signs in by itself. Tangent never sees your password or keys." : nil) {
                ForEach(shown) { k in AddAgentRow(kind: k, warned: $warned, last: k == shown.last && (showAll || near.count == others.count)) }
                if !showAll, near.count < others.count {
                    Button { showAll = true } label: {
                        Text("Show \(others.count - near.count) more").font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                            .padding(.horizontal, 14).frame(height: 40).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .task {
            await center.findInstalled()
            await center.checkConnected()
        }
    }
}

private struct AgentLogoTile: View {
    let kind: LocalAgentKind
    var body: some View {
        AgentProviderLogo(provider: AgentProvider.all.first { $0.id == kind.id } ?? .unknown(kind.title), size: 17)
            .frame(width: 30, height: 30)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

private struct ConnectedAgentRow: View {
    let kind: LocalAgentKind
    let last: Bool
    @State private var choosing = false

    var body: some View {
        let center = LocalAgentCenter.shared
        let status = center.status(kind.id)
        let on = !center.prefs.off.contains(kind.id)
        let isDefault = center.prefs.defaultKind == kind
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                AgentLogoTile(kind: kind)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 7) {
                        Text(kind.title).font(.inter(13, .medium)).foregroundStyle(on ? Color.cText : Color.cText2)
                        if isDefault {
                            Text("Default").font(.inter(11, .medium)).foregroundStyle(Color.cText2)
                                .padding(.horizontal, 6).frame(height: 18).background(Color.cSelected, in: RoundedRectangle(cornerRadius: 5))
                        }
                    }
                    Text(LocalAgentText.detail(kind, status)).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 12)
                if status.isReady, !status.models.isEmpty { modelButton(center, status) }
                Toggle(kind.title, isOn: Binding(get: { on }, set: { center.prefs.setOn(kind.id, $0) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
            if let fix = LocalAgentText.fix(kind, status) { FixLine(kind: kind, note: fix.note, command: fix.command) { Task { await center.check(kind, fresh: true) } } }
            if choosing { choices(center, status, isDefault: isDefault) }
        }
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    private func modelButton(_ center: LocalAgentCenter, _ status: LocalAgentStatus) -> some View {
        let choice = center.prefs.resolved(kind.id)
        return Button { withAnimation(.easeOut(duration: 0.14)) { choosing.toggle() } } label: {
            HStack(spacing: 6) {
                Text(status.models.first { $0.id == choice.model }?.title ?? "Model").foregroundStyle(Color.cText)
                if let e = choice.effort { Text(LocalAgentText.effort(e)).foregroundStyle(Color.cText3) }
                Glyph(name: choosing ? "chevron-up" : "chevron-down", size: 12).foregroundStyle(Color.cText3)
            }
            .font(.inter(12.5)).lineLimit(1)
        }
        .buttonStyle(BarButtonStyle()).fixedSize().help("Model and reasoning for new chats")
    }

    /// The model, its level, and what else can be done, in the row itself.
    private func choices(_ center: LocalAgentCenter, _ status: LocalAgentStatus, isDefault: Bool) -> some View {
        let choice = center.prefs.resolved(kind.id)
        let efforts = status.models.first { $0.id == choice.model }?.efforts ?? []
        return VStack(alignment: .leading, spacing: 12) {
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(status.models) { m in ModelLine(title: m.title, checked: m.id == choice.model) { center.prefs.choices[kind.id] = LocalAgentChoice(model: m.id, effort: choice.effort) } }
                }
            }
            .frame(height: min(CGFloat(status.models.count) * 30, 240)).scrollBounceBehavior(.basedOnSize)
            if efforts.count > 1 {
                HStack(spacing: 14) {
                    Text("Reasoning").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    EffortTrack(levels: efforts, level: choice.effort) { center.prefs.choices[kind.id] = LocalAgentChoice(model: choice.model, effort: $0) }.frame(width: 220)
                    Text(LocalAgentText.effort(choice.effort ?? "")).font(.inter(12.5)).foregroundStyle(Color.cText)
                }
                .padding(.leading, 8)
            }
            HStack(spacing: 8) {
                if !isDefault { BarButton(title: "Make default") { center.prefs.preferred = kind.id; center.prefs.setOn(kind.id, true) }.fixedSize() }
                BarButton(title: "Disconnect") { center.disconnect(kind.id) }.fixedSize()
            }
        }
        .padding(.leading, 48).padding(.trailing, 14).padding(.bottom, 14)
    }
}

private struct ModelLine: View {
    let title: String
    let checked: Bool
    let action: () -> Void
    @State private var hover = false
    var body: some View {
        Button(action: action) {
            HStack {
                Text(title).font(.inter(13)).foregroundStyle(Color.cText)
                Spacer()
                if checked { Glyph(name: "check", size: 13).foregroundStyle(Color.cText2) }
            }
            .padding(.horizontal, 8).frame(height: 30).background(hover ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 6)).contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }.accessibilityAddTraits(checked ? .isSelected : [])
    }
}

private struct AddAgentRow: View {
    let kind: LocalAgentKind
    @Binding var warned: String?
    let last: Bool

    var body: some View {
        let center = LocalAgentCenter.shared
        let status = center.status(kind.id)
        let busy = center.checking.contains(kind.id)
        let asks = warned == kind.id ? LocalAgentText.ownTools(kind) : nil
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                AgentLogoTile(kind: kind)
                VStack(alignment: .leading, spacing: 2) {
                    Text(kind.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text(status.state == .unknown || status.isReady ? kind.plan : LocalAgentText.detail(kind, status)).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer(minLength: 12)
                if busy { ProgressView().controlSize(.small) }
                if asks == nil {
                    BarButton(title: "Connect") {
                        if LocalAgentText.ownTools(kind) != nil { warned = kind.id } else { Task { await center.connect(kind) } }
                    }
                    .fixedSize().disabled(busy)
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
            if let asks {
                VStack(alignment: .leading, spacing: 10) {
                    Text(asks).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    HStack(spacing: 8) {
                        BarButton(title: "Connect anyway") { warned = nil; Task { await center.connect(kind) } }.fixedSize()
                        BarButton(title: "Cancel") { warned = nil }.fixedSize()
                    }
                }
                .padding(.leading, 56).padding(.trailing, 14).padding(.bottom, 14)
            } else if !busy, let fix = LocalAgentText.fix(kind, status) {
                FixLine(kind: kind, note: fix.note, command: fix.command) { Task { await center.connect(kind) } }
            }
        }
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }
}

/// The one command that gets an agent working, with a copy button.
private struct FixLine: View {
    @Environment(AppModel.self) private var app
    let kind: LocalAgentKind
    let note: String
    let command: String
    let again: () -> Void
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(note).font(.inter(12.5)).foregroundStyle(Color.cText2)
            HStack(spacing: 8) {
                HStack(spacing: 8) {
                    Text(command).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled).lineLimit(1).truncationMode(.middle)
                    Button {
                        app.copy(command)
                        copied = true
                        Task { try? await Task.sleep(for: .seconds(1.6)); copied = false }
                    } label: { Glyph(name: copied ? "check" : "copy", size: 13).foregroundStyle(Color.cText2).frame(width: 22, height: 22).contentShape(Rectangle()) }
                        .buttonStyle(.plain).help("Copy").accessibilityLabel(copied ? "Copied" : "Copy the command")
                }
                .padding(.leading, 10).padding(.trailing, 4).frame(height: 30)
                .background(Color.cHover, in: RoundedRectangle(cornerRadius: 7))
                BarButton(title: "Check again", action: again).fixedSize().disabled(LocalAgentCenter.shared.checking.contains(kind.id))
            }
        }
        .padding(.leading, 56).padding(.trailing, 14).padding(.bottom, 14)
    }
}
#endif
