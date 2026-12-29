import SwiftUI
import TangentKit

// Discussion threads in a project's or an initiative's activity feed: comments that are not
// updates, answered in one-level threads, and resolved when settled. Shared by the Mac and iOS
// apps; the server rules are in server/src/initiatives.rs.

/// "Leave a comment…": starts a thread on a project or initiative.
struct DiscussionComposer: View {
    @Environment(AppModel.self) private var app
    let target: Workspace.DiscussionTarget
    @State private var text = ""

    var body: some View {
        HStack(alignment: .bottom, spacing: 8) {
            Avatar(user: app.workspace.me, size: 20).padding(.bottom, 2)
            MarkdownEditor(text: $text, placeholder: "Leave a comment…", size: 13.5, onSubmit: send, name: "discussion")
                .frame(minHeight: 22, maxHeight: 180)
            Button(action: send) {
                Image(systemName: "arrow.up").font(.system(size: 11, weight: .bold)).foregroundStyle(.white)
                    .frame(width: 22, height: 22).background(Color.cAccent.opacity(text.isEmpty ? 0.4 : 1), in: Circle())
            }
            .buttonStyle(.plain).accessibilityLabel("Comment")
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func send() {
        guard app.workspace.startThread(on: target, body: text) != nil else { return }
        text = ""
    }
}

/// A discussion thread: open, the full card with a Resolve button; resolved, one line that says
/// who settled it, with Show and Reopen.
struct DiscussionThreadCard: View {
    @Environment(AppModel.self) private var app
    let root: Comment
    @State private var expanded = false

    var body: some View {
        let ws = app.workspace
        if let resolved = root.resolvedAt, !expanded {
            HStack(spacing: 8) {
                Image(systemName: "checkmark.circle.fill").font(.system(size: 13)).foregroundStyle(Color(hexString: "#3A9E6B"))
                (Text(ws.author(root.userId, agent: root.agentId)?.signature ?? "Someone").fontWeight(.medium).foregroundStyle(Color.cText2)
                    + Text(": " + Workspace.plainText(root.body)).foregroundStyle(Color.cText3))
                    .font(.inter(12.5)).lineLimit(1)
                Spacer(minLength: 8)
                Text("Resolved by \(ws.author(root.resolvedBy, agent: root.resolvedByAgentId)?.signature ?? "someone") \(DateText.relative(resolved))")
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                Button("Show") { expanded = true }.buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
            }
            .padding(.horizontal, 14).frame(height: 36)
            .background(Color.cPanelRaised.opacity(0.6), in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            .accessibilityElement(children: .combine)
        } else {
            CommentThreadCard(root: root)
                .overlay(alignment: .topLeading) {
                    if root.resolvedAt != nil {
                        Button("Hide") { expanded = false }.buttonStyle(.plain).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
                            .offset(x: 14, y: -16)
                    }
                }
        }
    }
}

/// Resolve (or reopen) a discussion thread: anyone who can see it may.
struct ResolveThreadButton: View {
    @Environment(AppModel.self) private var app
    let comment: Comment

    var body: some View {
        let resolved = comment.resolvedAt != nil
        Button { app.workspace.setResolved(comment.id, !resolved) } label: {
            HStack(spacing: 4) {
                Image(systemName: resolved ? "arrow.uturn.backward" : "checkmark").font(.system(size: 10.5, weight: .semibold))
                Text(resolved ? "Reopen" : "Resolve").font(.inter(12, .medium))
            }
            .foregroundStyle(Color.cText3)
            .padding(.horizontal, 7).frame(height: 22)
            .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(resolved ? "Open this thread again" : "Mark this thread settled; it folds into one line")
    }
}
