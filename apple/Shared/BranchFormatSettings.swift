import SwiftUI
import TangentKit

/// Settings › Integrations › GitHub › Branch format (GIT-08): the pattern copied branch names
/// follow, for the whole workspace. Admins change it (`PATCH /api/workspace`); the synced
/// workspace row brings it to everyone. Members see it read-only.
@MainActor
@Observable
final class BranchFormatUI {
    static let shared = BranchFormatUI()
    /// The custom format editor is open, with its draft.
    var editing = false
    var draft = ""
    /// Which issue the example uses ("Change issue" steps through them).
    var exampleIndex = 0
    var error: String?
    var busy = false

    func open(_ ws: Workspace) {
        draft = ws.info?.gitBranchFormat ?? BranchFormat.defaultFormat
        error = nil
        editing = true
    }

    /// Saves `format` (nil: the default). Returns nil, or the server's refusal.
    @discardableResult
    func save(_ app: AppModel, _ format: String?) async -> String? {
        guard let c = app.sync.config else { error = "Not connected."; return error }
        if let f = format, let p = BranchFormat.problem(f) { error = p; return p }
        busy = true
        defer { busy = false }
        do {
            let body = try JSONSerialization.data(withJSONObject: ["git_branch_format": format.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) } as Any? ?? NSNull()])
            try await WorkspaceAPI.update(c, json: body)
            error = nil
            editing = false
            return nil
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "The server didn't answer. Try again."
            return self.error
        }
    }

    /// The issue the example shows.
    func exampleIssue(_ ws: Workspace) -> Issue? {
        let list = ws.issues.values.filter { !$0.title.isEmpty }.sorted { (ws.identifier($0), $0.id) < (ws.identifier($1), $1.id) }
        guard !list.isEmpty else { return nil }
        return list[exampleIndex % list.count]
    }
}

struct BranchFormatSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = BranchFormatUI.shared
        let admin = ws.me?.isAdmin == true
        let current = ws.info?.gitBranchFormat
        let example = ui.exampleIssue(ws).map { ws.branchName($0) } ?? "tng-1-…"
        SettingsSection(title: "Branch format", detail: "The pattern used when someone copies an issue's git branch name (⇧⌘.). Branches that carry the issue's key link their pull requests to it.") {
            SettingsRow(label: "Format", detail: example, last: !ui.editing) {
                if admin {
                    Menu {
                        ForEach(BranchFormat.presets, id: \.format) { p in
                            Button { Task { await ui.save(app, p.format == BranchFormat.defaultFormat ? nil : p.format) } } label: {
                                if (current ?? BranchFormat.defaultFormat) == p.format { Label(p.title, systemImage: "checkmark") } else { Text(p.title) }
                            }
                        }
                        Divider()
                        Button("Custom…") { ui.open(ws) }
                    } label: {
                        Text(Self.title(current)).font(.inter(12.5, .medium))
                    }
                    .fixedSize()
                } else {
                    Text(Self.title(current)).font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
            }
            if ui.editing { CustomBranchFormatEditor() }
        }
        .id("integrations-github-branch")
    }

    static func title(_ format: String?) -> String {
        let f = format ?? BranchFormat.defaultFormat
        return BranchFormat.presets.first { $0.format == f }?.title ?? "Custom"
    }
}

/// "Custom branch format": the template with its variables, a hint, a live example on a real
/// issue, Cancel and Save format.
private struct CustomBranchFormatEditor: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = BranchFormatUI.shared
        let problem = BranchFormat.problem(ui.draft)
        let issue = ui.exampleIssue(ws)
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Custom branch format").font(.inter(14, .semibold))
                Spacer()
                Menu("Insert variable") {
                    ForEach(BranchFormat.variables, id: \.self) { v in Button("{{\(v)}}") { BranchFormatUI.shared.draft += "{{\(v)}}" } }
                }
                .fixedSize()
            }
            TextField("{{identifier}}-{{title}}", text: Binding(get: { ui.draft }, set: { BranchFormatUI.shared.draft = $0 }))
                .textFieldStyle(.roundedBorder).font(.system(size: 12.5, design: .monospaced))
            Text(problem ?? ui.error ?? (BranchFormat.linksToIssues(ui.draft) ? "Keep {{identifier}} in it so branches link to their issues." : "Add {{identifier}} so branches link to their issues."))
                .font(.inter(12))
                .foregroundStyle(problem != nil || ui.error != nil ? Color(hexString: "#E5484D") : BranchFormat.linksToIssues(ui.draft) ? Color.cText3 : Color(hexString: "#D9822B"))
            HStack {
                Text("Example").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                Spacer()
                Button("Change issue") { BranchFormatUI.shared.exampleIndex += 1 }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText2)
            }
            if let issue {
                HStack(spacing: 8) {
                    StatusIcon(state: ws.states[issue.stateId], size: 12)
                    Text(ws.identifier(issue)).font(.inter(12.5)).foregroundStyle(Color.cText3)
                    Text(issue.title).font(.inter(12.5)).lineLimit(1)
                }
                .padding(.horizontal, 10).frame(height: 32).frame(maxWidth: .infinity, alignment: .leading)
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                HStack(spacing: 8) {
                    Image(systemName: "arrow.triangle.branch").font(.system(size: 11)).foregroundStyle(Color.cText3)
                    Text(ws.branchName(issue, format: problem == nil ? ui.draft : nil))
                        .font(.system(size: 12.5, design: .monospaced)).lineLimit(1)
                }
                .padding(.horizontal, 10).frame(height: 32).frame(maxWidth: .infinity, alignment: .leading)
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            HStack {
                Spacer()
                BarButton(title: "Cancel") { BranchFormatUI.shared.editing = false }.fixedSize()
                BarButton(title: "Save format", prominent: true) { Task { await BranchFormatUI.shared.save(app, ui.draft) } }
                    .fixedSize().disabled(problem != nil || ui.busy)
            }
        }
        .padding(14)
    }
}
