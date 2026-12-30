import SwiftUI
import TangentKit

/// Settings › Connectors: GitHub, Linear and my coding agents. Everything else Tangent can talk
/// to is on Other services (`OtherServicesSettings`), behind Advanced.
struct ConnectorsSettings: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        if app.imports.plan?.source == .linear {
            ImportWizard()  // the Linear card's steps, in place (ImportViews.swift)
        } else {
            Text("Connectors").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 24)
            SettingsSection(title: "GitHub") {
                GitHubConnectionRows()  // GitHubConnectionCard without its own frame (GitHubConnectionCard.swift)
            }
            .id("integrations-github")
            LinearConnectorCard().id("integrations-linear")
            CodingAgentsCard().id("integrations-mcp")
        }
    }
}

// MARK: Linear

/// One card, one button: bring issues in from Linear with an API key, and again later for new ones.
struct LinearConnectorCard: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = app.imports
        let last = model.imports.first { $0.source == ImportSource.linear.rawValue && !["review", "undone"].contains($0.status) }
        SettingsSection(title: "Linear", detail: "Bring your Linear teams in: issues with their history, projects, cycles and documents. Nothing changes in Linear.") {
            if app.workspace.me?.isAdmin == true {
                SettingsRow(label: last == nil ? "Import your teams" : "Imported", detail: last.map(summary) ?? "You need an API key from Linear. Tangent uses it once and doesn't keep it.", last: true) {
                    BarButton(title: last == nil ? "Connect Linear" : "Import new issues", prominent: last == nil) { model.start(.linear) }.fixedSize()
                        .accessibilityIdentifier("connect-linear")
                }
            } else {
                SettingsRow(label: "Ask an admin", detail: "Only workspace admins can bring issues in from Linear.", last: true) { EmptyView() }
            }
        }
        .task(id: app.sync.config?.url) { await model.load(app) }
    }

    private func summary(_ r: ImportReview) -> String {
        let day = Dates.parse(r.createdAt).map(DateText.short)
        return [r.resultParts.joined(separator: ", "), day].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " on ")
            + ". Importing again brings in what is new and leaves the rest alone."
    }
}

// MARK: Coding agents

/// Tangent's own MCP server for my coding agents: pick one, paste one command, or hand the
/// agent a prompt that installs the connection and both skills by itself.
struct CodingAgentsCard: View {
    var body: some View {
        SettingsSection(title: "Coding agents", detail: "Let your coding agents find, write and update issues here. What they write is shown as theirs.") {
            CodingAgentSetup()
        }
    }
}

struct CodingAgentSetup: View {
    @Environment(AppModel.self) private var app
    /// Remembered on this device: the agent I set up last.
    @AppStorage("connectors.agent") private var picked = TangentMCPSetup.Client.claude.rawValue
    @State private var copied: String?

    private static let skills: [String: String] = {
        var found: [String: String] = [:]
        for name in TangentMCPSetup.skills {
            if let url = Bundle.main.url(forResource: name, withExtension: "md") { found[name] = try? String(contentsOf: url, encoding: .utf8) }
        }
        return found
    }()

    var body: some View {
        let client = TangentMCPSetup.Client(rawValue: picked) ?? .claude
        if let setup = TangentMCPSetup(server: app.sync.serverURL, load: { Self.skills[$0] }) {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 6) { ForEach(TangentMCPSetup.Client.allCases) { choice($0, on: $0 == client) } }
                if let command = setup.command(for: client) {
                    line(command, id: "command", help: "Copy the command")
                    note(client == .cursor ? "Paste this into your terminal, or open it in Cursor. Then choose Install and sign in."
                                           : "Paste this into your terminal. Your browser opens to sign in.")
                    if client == .cursor { CursorButton(link: setup.cursorLink) }
                } else {
                    line(setup.endpoint, id: "address", help: "Copy the address")
                    note("Add this address as an MCP server in your agent and sign in when it asks. Or copy the prompt below.")
                }
            }
            .padding(14)
            .overlay(alignment: .bottom) { SettingsDivider() }
            SettingsRow(label: "Or let your agent do it", detail: "Paste the prompt into any agent. It adds the connection and Tangent's skills by itself.", last: true) {
                BarButton(title: copied == "prompt" ? "Copied" : "Copy prompt for your agent", glyph: copied == "prompt" ? "check" : "copy", prominent: true) {
                    copy(setup.prompt, as: "prompt")
                }
                .fixedSize().accessibilityIdentifier("tangent-mcp-copy-prompt")
            }
            .task(id: copied) {
                guard copied != nil else { return }
                try? await Task.sleep(for: .seconds(2))
                if !Task.isCancelled { copied = nil }
            }
        } else {
            SettingsRow(label: "Not available here", detail: app.sync.serverURL == nil ? "Open a workspace first." : "Agents can only sign in to a server with a secure (https) address, or one on this computer.", last: true) { EmptyView() }
        }
    }

    private func choice(_ client: TangentMCPSetup.Client, on: Bool) -> some View {
        Button { picked = client.rawValue; copied = nil } label: {
            HStack(spacing: 6) {
                if client != .other {
                    Image("provider.\(client.rawValue)").resizable().interpolation(.high).scaledToFit().frame(width: 14, height: 14).accessibilityHidden(true)
                }
                Text(client.title).font(.inter(12.5, .medium))
            }
            .foregroundStyle(on ? Color.cText : Color.cText2)
            .padding(.horizontal, 10).frame(height: 28)
            .background(on ? Color.cSelected : Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(on ? Color.cBorderStrong : Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
        .pointTarget("connectors|agent|\(client.rawValue)")
    }

    /// The text to paste, whole, with its copy button.
    private func line(_ text: String, id: String, help: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text(text).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText)
                .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button { copy(text, as: id) } label: {
                Glyph(name: copied == id ? "check" : "copy", size: 14).foregroundStyle(Color.cText2).frame(width: 22, height: 18).contentShape(Rectangle())
            }
            .buttonStyle(.plain).help(help).accessibilityLabel(help)
        }
        .padding(10)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
    }

    private func copy(_ text: String, as kind: String) {
        app.copy(text)
        copied = kind
    }
}

private struct CursorButton: View {
    @Environment(\.openURL) private var openURL
    let link: String
    var body: some View {
        BarButton(title: "Open in Cursor", glyph: "arrow-up-right") { if let url = URL(string: link) { openURL(url) } }.fixedSize()
    }
}
