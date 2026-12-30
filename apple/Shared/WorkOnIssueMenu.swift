import SwiftUI
import TangentKit

/// "Work on issue": the issue's coding tools (REV-28 custom links, REV-29 the local script on
/// the Mac, Copy as prompt) and its branch name. A click opens the last tool used; the arrow
/// lists them all. Holding ⌥ leaves the issue's status alone this once (GIT-30, REV-30).
struct WorkOnIssueMenu: View {
    @Environment(AppModel.self) private var app
    /// The open issue (the actions use `targetIssueIds`, which is the open issue in its view).
    let issueId: String
    @State private var access = IssueCodingAccess.shared
    @State private var giving = false

    var body: some View {
        let ui = DevPrefsUI.shared
        let tools = app.workspace.mySettings.codingTools
        VStack(alignment: .leading, spacing: 4) {
            Menu {
                #if os(macOS)
                // The same as "New task" on the board of agents (AgentTaskEditor.swift).
                if let issue = app.workspace.issues[issueId], !AgentSessionRules.agents(app.workspace.agentUsers, team: issue.teamId, me: app.workspace.meId).isEmpty {
                    Button { giving = true } label: { Label("Give to agents…", systemImage: "person.2") }
                    Divider()
                }
                #endif
                // Built-in tools I switched on (ISS-39, AIAgentsViews.swift).
                ForEach(app.workspace.enabledBuiltinTools) { t in
                    Button { app.openIssue(inBuiltin: t) } label: { Label("Open in \(t.title)", systemImage: t.runsInTerminal ? "apple.terminal" : "arrow.up.forward.app") }
                }
                Button { access.open(issueId, app, coding: true) } label: { Label("Delegate to Tangent Code…", systemImage: "chevron.left.forwardslash.chevron.right") }
                Button { access.open(issueId, app) } label: { Label("Check cloud coding access…", systemImage: "checkmark.shield") }
                Button { app.copyIssuePrompt() } label: { Label("Copy as prompt", systemImage: "text.quote") }
                if !tools.isEmpty {
                    Section("Your tools") {
                        ForEach(tools) { t in
                            Button { app.openIssue(in: t) } label: { Label(t.name, systemImage: "arrow.up.forward.app") }
                        }
                    }
                }
                #if os(macOS)
                if CodingScript.shared.enabled {
                    Button { CodingScript.shared.run(app) } label: { Label("Custom script", systemImage: "terminal") }
                }
                #endif
                Divider()
                Button { app.copyBranchName() } label: { Label("Copy git branch name", systemImage: "arrow.triangle.branch") }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "chevron.left.forwardslash.chevron.right").font(.system(size: 11, weight: .semibold))
                    Text("Work on issue").font(.inter(12.5, .medium))
                }
                .foregroundStyle(Color.cText2)
            } primaryAction: {
                app.openLastCodingTool()
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
            #if os(macOS)
            .sheet(isPresented: $giving) { AgentTaskEditor(item: nil, about: issueId) { _ in } }
            #endif
            .help("Open in your last coding tool (⌘⌥.) · W then O lists them · hold ⌥ to keep the status")
            if let n = ui.notice, n.issueId == issueId { Text(n.text).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(2) }
        }
        .sheet(isPresented: Binding(get: { access.issue == issueId && access.server == app.sync.config },
                                    set: { if !$0 && access.issue == issueId { access.close() } })) {
            CodingAccessSheet(model: access)
        }
    }

}

extension WorkOnIssueMenu {
    struct PaletteTool {
        let id: String
        let title: String
        let icon: String
        let run: () -> Void
    }

    /// The command menu's entries for one issue: Copy as prompt, each tool link and, on the
    /// Mac, the custom script. ⌥ held while choosing one keeps the status (GIT-30, REV-30).
    @MainActor
    static func paletteItems(_ app: AppModel) -> [PaletteTool] {
        var out: [PaletteTool] = app.workspace.enabledBuiltinTools.compactMap { t in
            #if !os(macOS)
            if t.runsInTerminal { return nil }
            #endif
            return PaletteTool(id: "builtin-\(t.rawValue)", title: "Open in \(t.title)", icon: t.runsInTerminal ? "apple.terminal" : "arrow.up.forward.app") { app.openIssue(inBuiltin: t) }
        }
        out.append(PaletteTool(id: "copy-prompt", title: "Copy as prompt", icon: "text.quote") { app.copyIssuePrompt() })
        for t in app.workspace.mySettings.codingTools {
            out.append(PaletteTool(id: "tool-\(t.id)", title: "Open in \(t.name)", icon: "arrow.up.forward.app") { app.openIssue(in: t) })
        }
        #if os(macOS)
        if CodingScript.shared.enabled {
            out.append(PaletteTool(id: "custom-script", title: "Run custom script", icon: "terminal") { CodingScript.shared.run(app) })
        }
        #endif
        return out
    }
}

@MainActor @Observable
final class IssueCodingAccess {
    static let shared = IssueCodingAccess()
    var issue: String?
    var server: ServerConfig?
    var repository = "" {
        didSet { if oldValue != repository { message = nil; allowed = false } }
    }
    var message: String?
    var allowed = false
    var busy = false
    private var request = UUID()

    var coding = false
    var instructions = ""
    var verifyBrowser = false
    var mode: CodingAccess.TaskMode = .implement {
        didSet { message = nil }
    }

    var placeholder: String {
        switch mode {
        case .implement: "Describe the code change…"
        case .investigate: "What would you like to understand?"
        case .plan: "What change should the plan cover?"
        }
    }

    func open(_ id: String, _ app: AppModel, coding: Bool = false) {
        close()
        self.coding = coding
        server = app.sync.config
        issue = id
    }

    func close() {
        request = UUID()
        issue = nil
        coding = false
        mode = .implement
        instructions = ""
        verifyBrowser = false
        repository = ""
        message = nil
        allowed = false
        busy = false
        server = nil
    }

    func check(_ app: AppModel) async {
        guard let issue, let server, app.sync.config == server, !busy else { return }
        let id = UUID()
        request = id
        allowed = false
        message = nil
        busy = true
        defer { if request == id { busy = false } }
        do {
            if coding {
                let session = try await CodingAccess.start(server, issue: issue, repository: repository, instructions: instructions, verifyBrowser: verifyBrowser, mode: mode)
                guard request == id, app.sync.config == server else { return }
                close()
                let ui = AgentSessionsUI.shared
                ui.expanded.insert(session)
                if app.openIssueId == issue { ui.scrollTarget = session }
                return
            }
            let result = try await CodingAccess.check(server, issue: issue, repository: repository)
            guard request == id, app.sync.config == server, result.issue == issue else { return }
            allowed = result.allowed
            message = allowed ? "Your team has coding access and you can write to \(result.repository)." : "Coding is unavailable for this issue."
        } catch {
            guard request == id, app.sync.config == server else { return }
            message = (error as? Membership.Failure)?.message ?? (coding ? "Couldn’t confirm the session. Check issue activity before trying again." : "Couldn’t check coding access. Try again.")
        }
    }
}

#if os(macOS)
struct CodingSigningRow: View {
    @Environment(AppModel.self) private var app
    let rebase: Bool
    let close: () -> Void
    @State private var signing: (fingerprint: String?, required: Bool)?

    var body: some View {
        HStack(spacing: 6) {
            if rebase {
                Label(signing?.required == true ? "Signed commits required. Rebase locally." : "GitHub rebases without your key.", systemImage: "signature")
                    .fixedSize(horizontal: false, vertical: true)
            } else if let signing {
                Label(SigningKeyText.delegation(fingerprint: signing.fingerprint, required: signing.required),
                      systemImage: signing.required && signing.fingerprint == nil ? "exclamationmark.circle" : "signature")
                    .help(signing.fingerprint ?? "Commit signing")
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
            Button("Signing settings") {
                close()
                app.go(.settings(.codeReviews))
                app.settingsScrollTarget = "code-signing"
            }
            .buttonStyle(.link).foregroundStyle(Color.cAccent)
            .pointTarget("environment|coding|signing")
        }
        .font(.inter(12)).foregroundStyle(Color.cText2)
        .task(id: app.sync.config) {
            signing = nil
            guard let server = app.sync.config else { return }
            do {
                let policy = try await AgentReviewAPI.settings(server)
                let key = try await AgentReviewAPI.signingKey(server)
                guard !Task.isCancelled, app.sync.config == server else { return }
                signing = (key?.fingerprint, policy.requireSignedCommits)
            } catch {
                // Session creation still checks current server policy.
            }
        }
    }
}
#endif

private struct CodingAccessSheet: View {
    @Environment(AppModel.self) private var app
    @Bindable var model: IssueCodingAccess

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(model.coding ? "Delegate to Tangent Code" : "Cloud coding access").font(.inter(18, .semibold))
            if let id = model.issue, let issue = app.workspace.issues[id] {
                Text("\(app.workspace.identifier(issue))  \(issue.title)").font(.inter(13, .medium)).lineLimit(2)
            }
            TextField("owner/repository", text: $model.repository).textFieldStyle(.roundedBorder)
                .accessibilityLabel("GitHub repository").disabled(model.busy)
            if model.coding {
                Picker("Task", selection: $model.mode) {
                    ForEach(CodingAccess.TaskMode.allCases, id: \.self) { mode in Text(mode.title).tag(mode) }
                }
                .pickerStyle(.segmented).labelsHidden().disabled(model.busy)
                .pointTarget("environment|coding|mode")
                TextField(model.placeholder, text: $model.instructions, axis: .vertical)
                    .lineLimit(3...8).textFieldStyle(.roundedBorder).disabled(model.busy)
                if model.mode == .implement {
                    #if os(macOS)
                    VStack(alignment: .leading, spacing: 5) {
                        Toggle("Verify in browser", isOn: $model.verifyBrowser)
                            .toggleStyle(.checkbox).fixedSize().disabled(model.busy)
                            .pointTarget("environment|coding|browser")
                        if model.verifyBrowser {
                            Text("Describe the steps above. Anyone with access to the issue can see the screenshot. If the check fails, no pull request opens.")
                                .font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    CodingSigningRow(rebase: false) { model.close() }.disabled(model.busy)
                    #endif
                    Text("Your model receives issue details and selected source files. It can add files and edit or delete files it reads. Tangent Code tests the changes before opening a draft pull request with your GitHub account.")
                        .font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                } else {
                    Label("Your model reads issue details and selected source files. The answer appears on this issue. No edits, commands or pull requests.", systemImage: "eye")
                        .font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                }
            }
            HStack(alignment: .top, spacing: 8) {
                if model.busy { ProgressView().controlSize(.small) }
                else if model.message != nil {
                    Image(systemName: model.allowed ? "checkmark.circle.fill" : "exclamationmark.circle")
                        .foregroundStyle(model.allowed ? Color.green : Color.orange)
                }
                if model.busy || !model.coding || model.message != nil {
                    Text(model.busy ? "Checking GitHub permissions…" : model.message ?? "Check team and GitHub permissions without starting a session.")
                        .font(.inter(13)).foregroundStyle(model.coding && !model.busy ? Color.red : Color.cText2)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Divider()
            HStack {
                if model.message?.localizedCaseInsensitiveContains("GitHub") == true && !model.allowed {
                    Button("Connect GitHub") { model.close(); app.go(.settings(.integrations)) }.buttonStyle(.plain)
                }
                Spacer()
                BarButton(title: "Close") { model.close() }.keyboardShortcut(.cancelAction)
                    .disabled(model.coding && model.busy)
                Group {
                    if model.coding {
                        BarButton(title: model.mode == .implement ? "Start coding" : model.mode == .plan ? "Create plan" : "Investigate", prominent: true) { Task { await model.check(app) } }
                            .pointTarget("environment|coding|start")
                            .disabled(model.instructions.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    } else {
                        BarButton(title: "Check access", prominent: true) { Task { await model.check(app) } }
                            .keyboardShortcut(.defaultAction)
                            .pointTarget("environment|access|check")
                    }
                }.disabled(model.busy || model.repository.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }.padding(22).interactiveDismissDisabled(model.coding && model.busy)
        #if os(macOS)
        .frame(width: 450)
        #endif
    }
}
