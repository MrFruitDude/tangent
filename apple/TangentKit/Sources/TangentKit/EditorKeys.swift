import Foundation

/// What Return does in a Markdown editor: the one decision the real keyboard (`doCommandBy`
/// and the ⌘↩ key equivalent on the Mac, the key commands on iOS) and automation's `type`
/// share, so evidence from one is evidence for the other (PREF-05).
public enum EditorKeys {
    public enum ReturnAction: Equatable, Sendable {
        /// Pick the highlighted item of the open menu (slash, `@`, paste choice).
        case pickMenuItem
        /// Post the comment, reply or update, or create the item (the editor's submit action).
        case submit
        /// ⌘↩'s block meaning: tick a checklist item, leave a code block, table or section.
        case blockCommand
        /// A Markdown-aware new line (lists continue, tables move down).
        case newline
    }

    /// - Parameters:
    ///   - command: ⌘ is held.
    ///   - shift: ⇧ is held (Shift-Return always makes a new line).
    ///   - menuOpen: a pop-up menu of the editor is open.
    ///   - isComment: a comment box, where "post comments with Enter" applies.
    ///   - submitOnEnter: my "post comments with" choice is Enter.
    ///   - canSubmit: the editor has a submit action (comments, replies, updates and the
    ///     composers do; descriptions and pages don't).
    ///
    /// ⌘↩ submits wherever there is something to submit, even on a checklist item, in code, a
    /// table or a collapsible section; only editors with nothing to submit (descriptions,
    /// pages) give ⌘↩ its block meaning.
    public static func returnAction(command: Bool, shift: Bool, menuOpen: Bool, isComment: Bool,
                                    submitOnEnter: Bool, canSubmit: Bool) -> ReturnAction {
        if command { return canSubmit ? .submit : .blockCommand }
        if menuOpen { return .pickMenuItem }
        if isComment, submitOnEnter, canSubmit, !shift { return .submit }
        return .newline
    }
}
