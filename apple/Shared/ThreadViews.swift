import SwiftUI
import TangentKit

/// A top-level comment and its replies, in one card. Replying follows the thread;
/// the bell follows or unfollows it without replying. A notification for a reply
/// highlights the card it belongs to. A resolved thread folds to one line (its answer, if
/// one was chosen) until opened; an inline comment shows the description text it is on.
struct CommentThreadCard: View {
    @Environment(AppModel.self) private var app
    let root: Comment
    @State private var replying = false
    @State private var draft = ""

    /// The scroll id of a thread in the activity list (the activity ForEach's own id for a comment).
    static func anchor(_ commentId: String) -> String { "c:" + commentId }

    var body: some View {
        let ws = app.workspace
        let replies = ws.replies(to: root.id)
        let focused = app.focusedCommentId.map { id in id == root.id || replies.contains { $0.id == id } } ?? false
        let folded = root.isResolved && !app.expandedResolved.contains(root.id) && !focused
        Group {
            if folded {
                resolvedRow(replies)
            } else {
                VStack(alignment: .leading, spacing: 0) {
                    if root.isResolved { resolvedBanner }
                    if root.isResolved, let s = root.threadSummary { ThreadSummaryLine(summary: s).padding(.horizontal, 14).padding(.top, 10) }  // ISS-30
                    if let quote = root.anchorQuote, !quote.isEmpty {
                        InlineQuote(quote: quote, found: inlineFound)
                            .padding(.horizontal, 14).padding(.top, 12)
                    }
                    entry(root, avatar: 18, header: true)
                        .padding(14)
                    ForEach(replies) { r in
                        Rectangle().fill(Color.cBorder).frame(height: 1)
                        entry(r, avatar: 16, header: false)
                            .padding(.horizontal, 14).padding(.vertical, 12)
                            .background(app.focusedCommentId == r.id ? Color.cAccent.opacity(0.06) : .clear)
                    }
                    Rectangle().fill(Color.cBorder).frame(height: 1)
                    composer
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .clipShape(RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(focused ? Color.cAccent.opacity(0.7) : Color.cBorder, lineWidth: 1))
        // An unsent reply is a synced draft too (ISS-10): it comes back, box open, on any device.
        .modifier(CommentDraftSync(issueId: root.issueId, parentId: root.id, comment: $draft))
        .onChange(of: draft) { _, now in if !now.isEmpty { replying = true } }
    }

    private var inlineFound: Bool {
        // A page's inline thread quotes the page's body (DocumentViews.swift).
        if let doc = root.documentId { return app.workspace.documentAnchors(doc).first { $0.comment.id == root.id }?.range != nil }
        guard let issueId = root.issueId else { return false }
        return app.workspace.inlineAnchors(issueId: issueId).first { $0.comment.id == root.id }?.range != nil
    }

    /// A resolved thread, folded: who started it, its first line, the answer, how many replies.
    private func resolvedRow(_ replies: [Comment]) -> some View {
        let ws = app.workspace
        let answer = ws.answer(of: root.id)
        return Button { app.expandedResolved.insert(root.id) } label: {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Image(systemName: "checkmark.circle.fill").font(.system(size: 13)).foregroundStyle(Color.cAccent)
                    AuthorAvatar(userId: root.userId, agentId: root.agentId, outside: root.createdAs, size: 16)
                    Text(firstLine(root.body)).font(.inter(13)).foregroundStyle(Color.cText2).lineLimit(1)
                    Spacer(minLength: 8)
                    Text(replies.isEmpty ? "Resolved" : "Resolved · \(replies.count) \(replies.count == 1 ? "reply" : "replies")")
                        .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize()
                    Glyph(name: "chevron-down", size: 12).foregroundStyle(Color.cText3)
                }
                if let answer {
                    HStack(spacing: 6) {
                        Text("Answer").font(.inter(11.5, .semibold)).foregroundStyle(Color.cAccent)
                        AuthorAvatar(userId: answer.userId, agentId: answer.agentId, outside: answer.createdAs, size: 14)
                        Text(firstLine(answer.body)).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
                    }
                    .padding(.leading, 21)
                }
                if let s = root.threadSummary { ThreadSummaryLine(summary: s).padding(.leading, 21) }  // ISS-30 (AIAgentsViews.swift)
            }
            .padding(.horizontal, 14).padding(.vertical, 11).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Show resolved thread")
        .accessibilityLabel("Resolved thread: \(firstLine(root.body))")
    }

    /// The top of an opened resolved thread: who resolved it, Reopen, and fold it again.
    private var resolvedBanner: some View {
        let ws = app.workspace
        return HStack(spacing: 8) {
            Image(systemName: "checkmark.circle.fill").font(.system(size: 12)).foregroundStyle(Color.cAccent)
            Text("Resolved\(ws.author(root.resolvedBy, agent: root.resolvedByAgentId).map { " by \($0.signature)" } ?? "")\(root.resolvedAt.map { " · \(DateText.relative($0))" } ?? "")")
                .font(.inter(12)).foregroundStyle(Color.cText3)
            Spacer()
            Button("Reopen") { ws.reopenThread(root.id) }.buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
            Button("Collapse") { app.expandedResolved.remove(root.id); if app.focusedCommentId != nil { app.focusedCommentId = nil } }
                .buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
        }
        .padding(.horizontal, 14).frame(height: 32)
        .background(Color.cAccent.opacity(0.05))
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cBorder).frame(height: 1) }
    }

    private func firstLine(_ s: String) -> String {
        s.split(separator: "\n").first.map(String.init) ?? ""
    }

    private func entry(_ c: Comment, avatar: CGFloat, header: Bool) -> some View {
        CommentEntry(comment: c, root: root, avatar: avatar) {
            if header, !root.isResolved { resolveButton }
            // Thread follows notify about replies on issues only.
            if header, root.issueId != nil { followButton }
            // A discussion on a project or initiative is settled with Resolve (DiscussionViews.swift).
            if header, app.workspace.canResolve(root) { ResolveThreadButton(comment: root) }
        }
    }

    private var resolveButton: some View {
        Button { app.workspace.resolveThread(root.id) } label: {
            Image(systemName: "checkmark.circle").font(.system(size: 13)).foregroundStyle(Color.cText3)
                .frame(width: 22, height: 22).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Resolve thread")
        .accessibilityLabel("Resolve thread")
    }

    private var followButton: some View {
        let on = app.workspace.followsThread(root.id)
        return Button { app.workspace.toggleThreadFollow(root.id) } label: {
            HStack(spacing: 4) {
                Glyph(name: "bell", size: 12)
                Text(on ? "Following" : "Follow").font(.inter(12, .medium))
            }
            .foregroundStyle(on ? Color.cText2 : Color.cText3)
            .padding(.horizontal, 7).frame(height: 22)
            .background(on ? Color.cSidebarSelected : .clear, in: RoundedRectangle(cornerRadius: 5))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(on ? "Unfollow thread: stop getting notified about replies" : "Follow thread: get notified about replies")
    }

    @ViewBuilder private var composer: some View {
        if replying || app.replyingTo == root.id {
            HStack(alignment: .bottom, spacing: 8) {
                // One name per thread: the paperclip attaches to this box, not to the last one opened.
                // Dropping files and ⌘⇧A go to the editor's own controller.
                MarkdownEditor(text: $draft, placeholder: "Leave a reply…", size: 13.5, onSubmit: send, name: EditorNames.reply(root.id))
                    .frame(maxHeight: 180)
                AttachFilesButton(editor: EditorNames.reply(root.id))
                Button(action: send) {
                    Image(systemName: "arrow.up").font(.system(size: 11, weight: .bold)).foregroundStyle(.white)
                        .frame(width: 22, height: 22).background(Color.cAccent.opacity(draft.isEmpty ? 0.4 : 1), in: Circle())
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 14).padding(.vertical, 10)
        } else {
            Button { replying = true } label: {
                HStack(spacing: 8) {
                    Avatar(user: app.workspace.me, size: 16)
                    Text("Leave a reply…").font(.inter(13)).foregroundStyle(Color.cText3)
                    Spacer()
                }
                .padding(.horizontal, 14).frame(height: 38).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
    }

    private func send() {
        let body = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return }
        app.workspace.reply(to: root.id, body: body)
        if let issueId = root.issueId { app.workspace.saveCommentDraft(issueId: issueId, parentId: root.id, body: "") }
        draft = ""
        replying = false
        if app.replyingTo == root.id { app.replyingTo = nil }
    }
}

/// One comment in a thread: author, time, "edited", body, reactions, and a "…" menu (on hover)
/// with Copy link, New issue from comment, following the thread, resolving it (from a reply:
/// with that reply as the answer), Edit (its author) and Delete (its author or an admin).
struct CommentEntry<Trailing: View>: View {
    @Environment(AppModel.self) private var app
    let comment: Comment
    /// The thread's top-level comment (the comment itself when it is one).
    var root: Comment? = nil
    var avatar: CGFloat = 18
    @ViewBuilder var trailing: () -> Trailing
    @State private var hover = false
    @State private var draft = ""

    private var editing: Bool { app.editingCommentId == comment.id }
    private var thread: Comment { root ?? comment }

    var body: some View {
        let ws = app.workspace
        let c = comment
        let isAnswer = thread.resolvingCommentId == c.id && c.parentId != nil
        VStack(alignment: .leading, spacing: 6) {
            if c.parentId == nil { AskThreadBadge(comment: c) }
            HStack(spacing: 8) {
                AuthorAvatar(userId: c.userId, agentId: c.agentId, outside: c.createdAs, size: avatar)
                AuthorName(userId: c.userId, agentId: c.agentId, outside: c.createdAs)
                Text(DateText.relative(c.createdAt)).font(.inter(12)).foregroundStyle(Color.cText3)
                if c.isEdited {
                    Text(ws.editor(of: c).map { "(edited by \($0.signature))" } ?? "(edited)").font(.inter(12)).foregroundStyle(Color.cText3)
                        .help(c.updatedAt.map { "Edited \(DateText.relative($0))" } ?? "Edited")
                }
                if isAnswer {
                    Text("Answer").font(.inter(11.5, .semibold)).foregroundStyle(Color.cAccent)
                        .padding(.horizontal, 6).frame(height: 18).background(Color.cAccent.opacity(0.1), in: Capsule())
                }
                Spacer()
                if !editing {
                    Group {
                        AddReactionButton(target: .comment(c.id), compact: true)
                        Menu { menuItems } label: {
                            Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3)
                                .frame(width: 22, height: 22).contentShape(Rectangle())
                        }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        .help("Comment options")
                    }
                    #if os(macOS)
                    .opacity(hover ? 1 : 0)   // touch has no hover: iOS always shows them
                    #endif
                }
                trailing()
            }
            if editing {
                MarkdownEditor(text: $draft, placeholder: "Edit comment…", size: 13.5, onSubmit: save, name: "comment-edit")
                    .frame(maxHeight: 240)
                    .padding(8)
                    .background(Color.cWindow, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                HStack(spacing: 8) {
                    Spacer()
                    Button("Cancel") { app.editingCommentId = nil }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        .padding(.horizontal, 10).frame(height: 26)
                    Button(action: save) { Text("Save").font(.inter(13, .medium)) }
                        .buttonStyle(BarButtonStyle(prominent: true))
                        .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } else {
                MarkdownEditor(text: .constant(c.body), placeholder: "", size: 13.5, editable: false)
                if !ws.reactionGroups(on: .comment(c.id)).isEmpty {
                    ReactionsRow(target: .comment(c.id))
                }
            }
        }
        .contentShape(Rectangle())
        .onHover { hover = $0 }
        .contextMenu { if !editing { menuItems } }
        .onChange(of: editing, initial: true) { _, now in if now { draft = c.body } }
    }

    /// The "…" menu and the context menu.
    @ViewBuilder private var menuItems: some View {
        let ws = app.workspace
        let isRoot = comment.parentId == nil
        Button("Copy link") { app.copyCommentLink(comment.id) }
        Button("Copy text") { app.copy(comment.body) }
        if comment.issueId != nil {
            Button("New issue from comment") { app.newIssue(fromComment: comment.id) }
            Button("Create sub-issues from comment") { app.subIssues(fromComment: comment.id) }
            Button(ws.followsThread(thread.id) ? "Unsubscribe from thread" : "Subscribe to thread") { ws.toggleThreadFollow(thread.id) }
        }
        Divider()
        if thread.isResolved {
            if isRoot { Button("Reopen thread") { ws.reopenThread(thread.id) } }
            else if thread.resolvingCommentId != comment.id { Button("Mark as answer") { ws.resolveThread(thread.id, answer: comment.id) } }
        } else {
            Button(isRoot ? "Resolve thread" : "Resolve with this reply") { ws.resolveThread(thread.id, answer: isRoot ? nil : comment.id) }
        }
        if ws.canEdit(comment) || ws.canDelete(comment) { Divider() }
        if ws.canEdit(comment) { Button("Edit comment") { startEditing() } }
        if ws.canDelete(comment) { Button("Delete comment", role: .destructive) { ws.deleteComment(comment.id) } }
    }

    private func startEditing() {
        draft = comment.body
        app.editingCommentId = comment.id
    }

    private func save() {
        let body = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return }
        app.workspace.editComment(comment.id, body: body)
        app.editingCommentId = nil
    }
}
