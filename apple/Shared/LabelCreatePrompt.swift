import SwiftUI
import TangentKit

/// "New label…" in a labels menu (the new-issue composer on both platforms, an issue on iOS):
/// type a name, or Group/Name to make or reuse its group, then create it in the issue's team or
/// in the workspace. The new label is applied right away. The rules are the command menu
/// picker's (`Workspace.labelPick`), so both refuse the same names for the same reasons, and a
/// refused name keeps what was typed and says why (`LabelPrompt`, PROP-10).
struct LabelCreatePrompt: ViewModifier {
    /// `LabelUIState.promptFor` for the composer, which has no issue yet.
    static let composer = "composer"

    @Environment(AppModel.self) private var app
    let teamId: String?
    let issueId: String?
    let labelIds: [String]
    let onToggle: (String) -> Void

    func body(content: Content) -> some View {
        @Bindable var ui = app.labelUI
        let key = issueId ?? Self.composer
        let teamKey = teamId.flatMap { app.workspace.teams[$0]?.key }
        let shown = Binding(get: { ui.promptFor == key }, set: { if !$0, ui.promptFor == key { ui.prompt.close() } })
        #if os(macOS)
        // A sheet, not an alert: a macOS alert's field comes back empty when it reopens, so a
        // refused name would be lost. The sheet stays open on a refusal, with the text and why.
        content
            .sheet(isPresented: shown) {
                NewLabelSheet(teamKey: teamKey, create: { scope in create(scope ? teamId : nil) }, cancel: { ui.prompt.close() })
            }
        #else
        content
            .alert("New label", isPresented: shown) {
                TextField("Name, or Group/Name", text: $ui.promptText)
                if let teamId, let teamKey {
                    Button("Create in \(teamKey)") { create(teamId) }
                }
                Button("Create workspace label") { create(nil) }
                Button("Cancel", role: .cancel) { ui.prompt.close() }
            } message: {
                Text(ui.promptProblem.map { "Cannot create it: \($0)." } ?? "Group/Name (or Group:Name) puts the label in that group, and creates the group as single pick if needed.")
            }
        #endif
    }

    private func create(_ scope: String?) {
        Self.create(app, text: app.labelUI.promptText, scope: scope, issueId: issueId, labelIds: labelIds, onToggle: onToggle)
    }

    /// What the prompt's Create buttons do (and the `fixlabels prompt-create` automation verb):
    /// creates or reuses the label `text` names in `scope` (a team id, or nil for the workspace)
    /// and applies it to the issue, or adds it to the composer's labels. Returns the label id and
    /// closes the prompt, or returns nil with the prompt still open, the text kept and
    /// `promptProblem` set to the reason.
    @discardableResult @MainActor
    static func create(_ app: AppModel, text: String, scope: String?, issueId: String?, labelIds: [String], onToggle: (String) -> Void) -> String? {
        let ui = app.labelUI
        let key = issueId ?? composer
        if ui.promptFor == nil { ui.prompt.open(key) }
        ui.promptText = text
        let id = ui.prompt.create(in: app.workspace, scope: scope, applyTo: issueId.map { [$0] } ?? [])
        #if os(iOS)
        // An alert closes itself on any button: reopen it with the text and the reason.
        if id == nil {
            let kept = ui.prompt
            DispatchQueue.main.async { ui.prompt = kept }
        }
        #endif
        if let id, issueId == nil, !labelIds.contains(id) { onToggle(id) }
        return id
    }
}

#if os(macOS)
/// The Mac's "New label" sheet: the name field, why the last try was refused, and the create
/// buttons. Return creates in the team when there is one.
private struct NewLabelSheet: View {
    @Environment(AppModel.self) private var app
    let teamKey: String?
    /// `true`: in the team; `false`: in the workspace.
    let create: (Bool) -> Void
    let cancel: () -> Void
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var ui = app.labelUI
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("New label").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                Spacer()
                Button(action: cancel) { Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).keyboardShortcut(.cancelAction)
            }
            TextField("Name, or Group/Name", text: $ui.promptText)
                .textFieldStyle(.plain).font(.inter(17, .semibold)).foregroundStyle(Color.cText)
                .padding(.top, 14)
                .focused($focused)
                .onSubmit { create(teamKey != nil) }
                .onChange(of: ui.promptText) { _, _ in ui.promptProblem = nil }
            Group {
                if let problem = ui.promptProblem {
                    Text("Cannot create it: \(problem).").foregroundStyle(Color.red)
                } else {
                    Text("Group/Name (or Group:Name) puts the label in that group, and creates the group as single pick if needed.").foregroundStyle(Color.cText3)
                }
            }
            .font(.inter(12)).fixedSize(horizontal: false, vertical: true).padding(.top, 10)
            HStack(spacing: 8) {
                Spacer()
                BarButton(title: "Cancel", action: cancel).fixedSize()
                BarButton(title: "Create workspace label", prominent: teamKey == nil) { create(false) }.fixedSize()
                if let teamKey {
                    BarButton(title: "Create in \(teamKey)", prominent: true) { create(true) }.fixedSize()
                }
            }
            .padding(.top, 18)
        }
        .padding(20)
        .frame(width: 420)
        .background(Color.cPanel)
        .onAppear { focused = true }
    }
}
#endif
