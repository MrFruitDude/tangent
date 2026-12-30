import SwiftUI
import TangentKit

// Wave 31 `ai-agents` (TangentKit `AIAgents.swift`): built-in coding tools and the standing
// prompt (ISS-39), the AI filter (VIEW-38) and resolved thread summaries (ISS-30).

// MARK: - ISS-39: opening an issue in a built-in coding tool

extension DevPrefsUI {
    /// Claude Code and Codex start in this folder on this Mac (none: the home folder). Kept
    /// per Mac; automated runs keep it in memory only.
    var terminalWorkDir: String? {
        get { AppModel.automated ? automationWorkDir : UserDefaults.standard.string(forKey: "TangentCodingWorkDir") }
        set {
            let v = newValue?.trimmingCharacters(in: .whitespaces)
            let clean = (v?.isEmpty ?? true) ? nil : v
            if AppModel.automated { automationWorkDir = clean } else { UserDefaults.standard.set(clean, forKey: "TangentCodingWorkDir") }
        }
    }
}

extension AppModel {
    /// ISS-39: the focused or open issue in a built-in tool, with my standing prompt. Cursor
    /// opens its prompt link; Claude Code and Codex start in my terminal (Mac only). Automated
    /// runs only record what would open.
    @discardableResult
    func openIssue(inBuiltin tool: BuiltinCodingTool, skipStart: Bool? = nil) -> BuiltinToolLaunch? {
        guard let id = targetIssueIds.first else { return nil }
        #if !os(macOS)
        if tool.runsInTerminal { return nil }
        #endif
        let skip = skipStart ?? Self.skipStartHeld
        return withText(of: id) { [self] in open(id, inBuiltin: tool, skipStart: skip) }
    }

    private func open(_ id: String, inBuiltin tool: BuiltinCodingTool, skipStart: Bool) -> BuiltinToolLaunch? {
        let ui = DevPrefsUI.shared
        guard let launch = workspace.builtinLaunch(id, tool: tool, server: sync.config?.url, workDir: ui.terminalWorkDir,
                                                   skipStart: skipStart) else { return nil }
        ui.lastTool = "builtin:\(tool.rawValue)"
        ui.lastBuiltin = launch
        ui.notice = (id, "Opened in \(tool.title)")
        switch launch {
        case .url(let url): ui.openExternal(url)
        case .terminal(let t):
            #if os(macOS)
            TerminalLauncher.open(t)
            #endif
        }
        return launch
    }

    /// The last coding tool used (Work on issue's click, ⌘⌥.), else Copy as prompt.
    func openLastCodingTool(skipStart: Bool? = nil) {
        let last = DevPrefsUI.shared.lastTool ?? ""
        let tools = workspace.mySettings.codingTools
        if last.hasPrefix("builtin:"), let tool = BuiltinCodingTool(rawValue: String(last.dropFirst(8))), workspace.enabledBuiltinTools.contains(tool) {
            openIssue(inBuiltin: tool, skipStart: skipStart); return
        }
        if last.hasPrefix("link:"), let t = tools.first(where: { $0.id == String(last.dropFirst(5)) }) {
            openIssue(in: t, skipStart: skipStart); return
        }
        #if os(macOS)
        if last == "script", CodingScript.shared.enabled { _ = CodingScript.shared.run(self, skipStart: skipStart ?? Self.skipStartHeld); return }
        #endif
        copyIssuePrompt(skipStart: skipStart)
    }
}

// MARK: - ISS-30: resolved thread summaries

/// The recap under a resolved thread: the model's summary, "Summarizing…" or why there is none.
struct ThreadSummaryLine: View {
    let summary: ThreadSummary

    var body: some View {
        HStack(alignment: .top, spacing: 7) {
            if summary.status == .pending {
                ProgressView().controlSize(.mini).frame(width: 13, height: 13)
            } else {
                Image(systemName: "sparkles").font(.system(size: 11, weight: .medium))
                    .foregroundStyle(summary.status == .failed ? Color.cText3 : Color.cAccent).frame(width: 13, height: 15)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text("Summary").font(.inter(11.5, .semibold)).foregroundStyle(Color.cText3)
                Text(summary.line).font(.inter(12.5)).foregroundStyle(summary.status == .ready ? Color.cText2 : Color.cText3)
                    .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
            }
            Spacer(minLength: 0)
        }
        .help(summary.model.map { "Written by \($0) when the thread was resolved" } ?? "Written when the thread was resolved")
        .accessibilityElement(children: .combine)
    }
}

/// Team settings › Discussions: the team's switch for resolved thread summaries.
struct ThreadSummariesTeamSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        if let team = ws.teams[teamId] {
            SettingsSection(title: "Discussions", detail: "Comment threads on this team's issues.") {
                SettingsRow(label: "Resolved thread summaries", detail: "When someone resolves a thread, your workspace's AI writes a short recap of what it settled, shown with the thread.", last: true) {
                    Toggle("Resolved thread summaries", isOn: Binding(get: { team.resolvedThreadSummaries }, set: { ws.setResolvedThreadSummaries(team: teamId, $0) }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                        .disabled(ws.me?.isGuest == true)
                }
            }
        }
    }
}

// MARK: - VIEW-38: AI filter

@MainActor
@Observable
final class AIFilterUI {
    static let shared = AIFilterUI()
    var open = false
    var text = ""
    var running = false
    var error: String?
    /// What the last request added, for the bar and automation.
    var note: String?
    var last: AIFilterResult?
    /// Focus the field when the bar opens.
    var focusTick = 0
    /// The view the bar was opened on: it shows there only.
    var viewKey: String?

    func show(_ app: AppModel) {
        open = true; error = nil; note = nil; focusTick &+= 1; viewKey = app.viewKey
    }

    /// Whether the bar shows on the current view.
    func isOpen(_ app: AppModel) -> Bool { open && viewKey == app.viewKey }

    func close() {
        open = false; text = ""; error = nil; note = nil; running = false
    }

    /// Ask the server, then add the conditions to the view's filter.
    func run(_ app: AppModel) async {
        if let p = AIFilterRules.problem(text) { error = p; return }
        running = true; error = nil; note = nil
        defer { running = false }
        // The answer belongs to the view the request started from.
        let startedOn = app.viewKey
        do {
            let r = try await app.sync.aiFilter(text.trimmingCharacters(in: .whitespacesAndNewlines), teamId: app.filter.teamId)
            last = r
            guard AIFilterRules.lands(startedOn: startedOn, now: app.viewKey) else {
                note = AIFilterRules.movedOn
                return
            }
            app.viewFilter = AIFilterRules.merge(app.viewFilter, r.filter)
            let n = r.filter.conditions.count + r.filter.groups.count
            note = ["Added \(n) \(n == 1 ? "condition" : "conditions")", AIFilterRules.droppedNote(r)].compactMap { $0 }.joined(separator: " · ")
        } catch {
            self.error = error.localizedDescription
        }
    }
}

/// The plain-language filter bar under the view bar: describe what you want, Return applies.
struct AIFilterBar: View {
    @Environment(AppModel.self) private var app
    @FocusState private var focused: Bool

    var body: some View {
        let ui = AIFilterUI.shared
        HStack(spacing: 8) {
            Image(systemName: "sparkles").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cAccent)
            TextField("Describe the issues you want to see, like “my urgent bugs due this week”", text: Binding(get: { ui.text }, set: { ui.text = $0 }))
                .textFieldStyle(.plain).font(.inter(13))
                .focused($focused)
                .onSubmit { Task { await ui.run(app) } }
                .disabled(ui.running)
            if ui.running {
                ProgressView().controlSize(.small)
                Text("Filtering…").font(.inter(12)).foregroundStyle(Color.cText3)
            } else if let e = ui.error {
                Text(e).font(.inter(12)).foregroundStyle(Color(hexString: "#E5484D")).lineLimit(1).truncationMode(.tail)
            } else if let n = ui.note {
                Text(n).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1).truncationMode(.tail)
            }
            BarButton(title: "Apply", prominent: true) { Task { await ui.run(app) } }
                .fixedSize().disabled(ui.running || AIFilterRules.problem(ui.text) != nil)
            Button { ui.close() } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3).frame(width: 20, height: 20).contentShape(Rectangle()) }
                .buttonStyle(.plain).help("Close AI filter")
        }
        .padding(.horizontal, 14).frame(height: 38)
        .background(Color.cAccent.opacity(0.05))
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cBorder).frame(height: 1) }
        .onAppear { focused = true }
        .onChange(of: ui.focusTick) { _, _ in focused = true }
        #if os(macOS)
        .onExitCommand { ui.close() }
        #endif
    }
}
