import SwiftUI
import TangentKit

/// The directory shortcut and individual MCP listings use the same workspace handoff.
struct MCPSetupPanel: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openSettings) private var openSettings
    @State private var copied: String?
    let server: URL?

    private static let files: [String: String] = {
        var result: [String: String] = [:]
        for name in TangentMCPSetup.skills {
            if let url = Bundle.main.url(forResource: name, withExtension: "md") {
                result[name] = try? String(contentsOf: url, encoding: .utf8)
            }
        }
        return result
    }()

    var body: some View {
        if let setup = TangentMCPSetup(server: server, load: { Self.files[$0] }) {
            VStack(alignment: .leading, spacing: 10) {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 12) { summary; Spacer(); copyButton(setup) }
                    VStack(alignment: .leading, spacing: 10) { summary; copyButton(setup) }
                }
                DisclosureGroup("Review prompt and connection") {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text(setup.endpoint).font(.system(size: 12, design: .monospaced))
                                .textSelection(.enabled).lineLimit(1).truncationMode(.middle)
                                .help(setup.endpoint)
                            Spacer()
                            BarButton(title: copied == "endpoint" ? "Copied" : "Copy URL") {
                                copy(setup.endpoint, as: "endpoint")
                            }
                        }
                        #if os(macOS)
                        Text("Manual setup for unmanaged clients").font(.inter(12, .medium))
                        HStack(spacing: 8) {
                            BarButton(title: copied == "claude" ? "Copied" : "Copy Claude Code command") {
                                copy(setup.claudeCommand, as: "claude")
                            }
                            BarButton(title: copied == "codex" ? "Copied" : "Copy Codex command") {
                                copy(setup.codexCommand, as: "codex")
                            }
                        }
                        #endif
                        Text("Sign in when prompted. For clients without browser sign-in, use a scoped personal key.")
                            .fixedSize(horizontal: false, vertical: true)
                        if MemberRules.seesWorkspaceWide(app.workspace.me) {
                            BarButton(title: "API keys") {
                                if let openSettings { openSettings(.api) } else { app.go(.settings(.api)) }
                            }
                        }
                        Text("Setup prompt").font(.inter(12, .medium))
                        ScrollView {
                            Text(setup.prompt).font(.system(size: 12, design: .monospaced))
                                .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                                .padding(10)
                        }
                        .frame(height: 200)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    }.padding(.top, 8)
                }
                .font(.inter(12)).foregroundStyle(Color.cText2)
            }
            .task(id: copied) {
                guard copied != nil else { return }
                do { try await Task.sleep(for: .seconds(2)); copied = nil } catch {}
            }
            .onChange(of: server) { copied = nil }
        } else {
            Text(server == nil ? "Connect to a workspace to set up MCP." :
                Self.files.count != TangentMCPSetup.skills.count ? "The setup skills are missing from this app." :
                "Use an HTTPS workspace or a local server to set up MCP.")
                .font(.inter(12.5)).foregroundStyle(Color.cText2)
        }
    }

    private var summary: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text("Issues and collaboration").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text("Find work, share findings and ask for help.").font(.inter(12)).foregroundStyle(Color.cText3)
        }.fixedSize(horizontal: false, vertical: true)
    }

    private func copyButton(_ setup: TangentMCPSetup) -> some View {
        BarButton(title: copied == "prompt" ? "Prompt copied" : "Copy setup prompt", glyph: "copy", prominent: true) {
            copy(setup.prompt, as: "prompt")
        }.fixedSize().accessibilityIdentifier("tangent-mcp-copy-prompt")
    }

    private func copy(_ text: String, as kind: String) {
        app.copy(text)
        copied = kind
    }
}
