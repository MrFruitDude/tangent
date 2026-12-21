#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Readouts for the desktop look pass round 2, area "local":
///
///     ll composer         the composer's description: the editor's height, the height it shows and
///                         whether it scrolls inside the card ("editor=… visible=… scrolls=…")
///     ll sidebar          the list the window shows (what the sidebar marks) and the open issue
///     ll inbox            the inbox pane: open notification's issue, its comment, and whether the
///                         pane holds its top or went to the comment
///     ll inbox-jump       the pane header's "Go to comment"
///     ll board            the project board's hidden edges ("leading=… trailing=…")
///     ll board-next       the board's next-column button
extension Automation {
    func lookLocalVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "ll" else { return nil }
        let ws = app.workspace
        switch arg.trimmingCharacters(in: .whitespaces) {
        case "composer":
            guard app.newIssue != nil else { return "error no composer" }
            guard let tv = MarkdownEditorController.named("new-description")?.view else { return "error no description editor" }
            let visible = tv.enclosingScrollView?.contentView.bounds.height ?? tv.frame.height
            return String(format: "editor=%.0f visible=%.0f scrolls=%@", tv.frame.height, visible, tv.frame.height > visible + 1 ? "yes" : "no")
        case "sidebar":
            let open = app.openIssueId.flatMap { ws.issues[$0] }.map { ws.identifier($0) } ?? "-"
            let place: String = switch app.destination {
            case .team(let t): "issues of \(ws.teams[t]?.name ?? t)"
            case .triage(let t): "triage of \(ws.teams[t]?.name ?? t)"
            default: "\(app.destination)"
            }
            return "selected=\(place) open=\(open)"
        case "inbox":
            guard let id = app.inboxSelection, let n = ws.notifications[id] else { return "none" }
            let issue = n.issueId.flatMap { ws.issues[$0] }.map { "\(ws.identifier($0)) \($0.title)" } ?? "-"
            let ui = InboxDetailUI.shared
            let holds = n.commentId.map { ui.holdsTop($0) } ?? true
            return "header=\(issue) comment=\(n.commentId ?? "-") pane=\(holds ? "top" : "comment")"
        case "inbox-jump":
            InboxDetailUI.shared.jumped = true
            try? await Task.sleep(for: .milliseconds(700))
            return "ok"
        case "board":
            let h = ProjectBoardScrollUI.shared.hidden
            return "leading=\(h.leading) trailing=\(h.trailing)"
        case "board-next":
            ProjectBoardScrollUI.shared.steps += 1
            try? await Task.sleep(for: .milliseconds(400))
            let h = ProjectBoardScrollUI.shared.hidden
            return "leading=\(h.leading) trailing=\(h.trailing)"
        default:
            return "error usage: ll composer|sidebar|inbox|inbox-jump|board|board-next"
        }
    }
}
#endif
