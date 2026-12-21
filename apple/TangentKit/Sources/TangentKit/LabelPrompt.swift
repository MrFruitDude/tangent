import Foundation

/// The "New label" prompt of a labels menu (the new-issue composer, an issue): which menu it is
/// open for, what is typed and why the last create was refused. A refused create keeps the
/// prompt open with the typed text and the reason, so the person fixes the name instead of
/// typing it again (PROP-10). The rules are the command menu picker's (`Workspace.labelPick`).
public struct LabelPrompt: Equatable, Sendable {
    /// The labels menu the prompt is open for (an issue id, or a caller's key such as the
    /// composer's), or nil when closed.
    public var target: String?
    public var text = ""
    public var problem: String?

    public init() {}

    public var isOpen: Bool { target != nil }

    public mutating func open(_ target: String, text: String = "") {
        self.target = target
        self.text = text
        problem = nil
    }

    public mutating func close() {
        target = nil
        text = ""
        problem = nil
    }

    /// Creates or reuses the label the typed text names in `scope` (a team id, or nil for the
    /// workspace) and applies it to `applyTo`. Returns the label id and closes the prompt; or
    /// returns nil and stays open with the text kept and `problem` saying why.
    @MainActor
    public mutating func create(in ws: Workspace, scope: String?, applyTo issueIds: [String]) -> String? {
        switch ws.labelPick(text, teamId: scope) {
        case nil:
            problem = "type a name for the label"
            return nil
        case .invalid(let why)?:
            problem = why
            return nil
        default:
            break
        }
        guard let id = ws.createLabelFromPicker(text, teamId: scope, applyTo: issueIds) else {
            problem = "it could not be created"
            return nil
        }
        close()
        return id
    }
}
