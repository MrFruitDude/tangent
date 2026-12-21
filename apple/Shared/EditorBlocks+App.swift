import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif

/// Where a composer opened from selected text came from: the editor, the span and its text,
/// so the span can become a mention of the new issue once it exists.
struct SelectionSource: Equatable {
    var editor: String?
    var range: NSRange
    var text: String
    /// The issue whose description or comment it was, for when the editor has gone.
    var issueId: String?
}

extension AppModel {
    /// Connects the editor's blocks to the workspace: object mentions, pasted issue keys, the
    /// selection toolbar's issue actions, `tangent://` links and the emoji picker for callouts.
    func installEditorBlocks() {
        EditorBlockHooks.issueContext = { [weak self] name in
            guard let self, let open = self.openIssueId, let name else { return nil }
            return name == "description" || name == "comment" || name.hasPrefix("reply-") ? open : nil
        }
        EditorBlockHooks.objects = { [weak self] q in self?.workspace.mentionObjects(matching: q) ?? [] }
        EditorBlockHooks.pastedMention = { [weak self] s in self?.workspace.pastedMention(s) }
        EditorBlockHooks.createIssue = { [weak self] c in self?.newIssueFromSelection(c) }
        EditorBlockHooks.createSubIssues = { [weak self] c, template in self?.subIssuesFromSelection(c, templateId: template) }
        EditorBlockHooks.templates = { [weak self] issueId in
            guard let self, let team = self.workspace.issues[issueId]?.teamId else { return [] }
            return self.workspace.templates(for: team).filter { !$0.isForm }.map { ($0.id, $0.name) }
        }
        EditorBlockHooks.comment = { [weak self] c in
            guard let self, let issue = self.openIssueId, let sel = c.view?.selection else { return }
            _ = self.startInlineComment(issueId: issue, range: sel)
        }
        EditorBlockHooks.openLink = { [weak self] url in self?.handle(url) }
        EditorBlockHooks.mentionChip = { [weak self] chip, text in
            guard let ws = self?.workspace else { return nil }
            let shown = ws.mentionDisplay(chip, in: text)
            guard shown.isLive else { return nil }
            let state = chip.kind == .issue ? ws.mentionedIssue(chip.url).flatMap { ws.states[$0.stateId] } : nil
            let project = chip.kind == .project ? ws.projects[String(chip.url.dropFirst("tangent://project/".count))] : nil
            let page = chip.kind == .page ? ws.documents[String(chip.url.dropFirst("tangent://document/".count))] : nil
            return MentionChipInfo(display: shown, state: state, color: project?.color ?? page?.color, emoji: page?.icon ?? project?.icon)
        }
        #if os(macOS)
        EditorBlockHooks.pickEmoji = { [weak self] view, rect, pick in
            guard let self else { return }
            let pop = NSPopover()
            pop.behavior = .transient
            pop.contentViewController = NSHostingController(rootView: EmojiPicker { e in pick(e); pop.close() }.environment(self).frame(width: 300, height: 320))
            pop.show(relativeTo: rect, of: view, preferredEdge: .maxY)
        }
        #endif
    }

    /// "New issue" in the selection toolbar (ISS-02): the composer opens with the selected
    /// text, its first line as the title and the whole passage as the description when it is
    /// longer. Once created, the selected text becomes a mention of the new issue.
    func newIssueFromSelection(_ c: MarkdownEditorController) {
        guard let view = c.view else { return }
        let sel = view.selection
        guard sel.length > 0 else { return }
        let text = (view.markdown as NSString).substring(with: sel)
        let context = EditorBlockHooks.issueContext(c.name).flatMap { workspace.issues[$0] }
        let lines = text.split(whereSeparator: \.isNewline).map { MarkdownBlocks.plainLine(String($0)) }.filter { !$0.isEmpty }
        guard let first = lines.first else { return }
        startNewIssue(teamId: context?.teamId, resume: false)
        guard var d = newIssue else { return }
        d.title = first.count > 120 ? String(first.prefix(119)) + "…" : first
        if lines.count > 1 || first.count > 120 { d.description = text }
        if let p = context?.projectId { d.projectId = p }
        d.fromSelection = SelectionSource(editor: c.name, range: sel, text: text, issueId: context?.id)
        newIssue = d
    }

    /// Runs `then` once the server has numbered these new issues (their mentions need the
    /// identifier), or after a few seconds offline.
    func whenNumbered(_ ids: [String], _ then: @escaping @MainActor () -> Void) {
        let done = { ids.allSatisfy { self.workspace.issues[$0]?.number != nil } }
        if done() { then(); return }
        Task { @MainActor in
            for _ in 0..<60 where !done() { try? await Task.sleep(for: .milliseconds(100)) }
            then()
        }
    }

    /// Replaces the source text with a mention of the issue made from it.
    func finishIssueFromSelection(_ s: SelectionSource, issueId: String) {
        whenNumbered([issueId]) { [weak self] in self?.replaceSelection(s, issueId: issueId) }
    }

    private func replaceSelection(_ s: SelectionSource, issueId: String) {
        guard let issue = workspace.issues[issueId] else { return }
        let mention = workspace.mention(issue: issue).markdown
        if let name = s.editor, let c = MarkdownEditorController.named(name), let view = c.view {
            let ns = view.markdown as NSString
            var r = s.range
            if NSMaxRange(r) > ns.length || ns.substring(with: r) != s.text { r = ns.range(of: s.text) }
            if r.location != NSNotFound {
                view.applyEdit(MarkdownEdit(ns.replacingCharacters(in: r, with: mention), NSRange(location: r.location + (mention as NSString).length, length: 0)))
                if !view.hasFocus { c.commit?() }
                return
            }
        }
        // The editor has gone: change the issue's saved description directly.
        if let id = s.issueId, let source = workspace.issues[id], let r = source.description.range(of: s.text) {
            workspace.updateIssues([id], ["description": .string(source.description.replacingCharacters(in: r, with: mention))])
        }
    }

    /// "Sub-issues" in the selection toolbar (PROP-31): each selected line or list item becomes
    /// a sub-issue of the editor's issue (optionally from a template) and turns into its mention.
    func subIssuesFromSelection(_ c: MarkdownEditorController, templateId: String?) {
        guard let view = c.view, let parent = EditorBlockHooks.issueContext(c.name) else { return }
        let snapshot = view.markdown
        let items = MarkdownBlocks.contentItems(snapshot, selection: view.selection)
        let ids = workspace.createSubIssues(parent: parent, titles: items.map(\.title), templateId: templateId)
        guard !ids.isEmpty else { return }
        whenNumbered(ids) { [weak self, weak c] in
            guard let self, let c, let view = c.view, view.markdown == snapshot else { return }
            let mentions = ids.compactMap { self.workspace.issues[$0].map { self.workspace.mention(issue: $0).markdown } }
            guard mentions.count == items.count else { return }
            let out = MarkdownBlocks.replaceItems(snapshot, items, with: mentions)
            view.applyEdit(MarkdownEdit(out, NSRange(location: min(view.selection.location, (out as NSString).length), length: 0)))
            c.commit?()
        }
    }

    /// "Create sub-issues from comment" (PROP-31): its list items (or lines) become sub-issues
    /// of the comment's issue; the author's own comment then mentions them.
    @discardableResult
    func subIssues(fromComment id: String, templateId: String? = nil) -> [String] {
        guard let comment = workspace.comments[id], let parent = comment.issueId else { return [] }
        let items = MarkdownBlocks.contentItems(comment.body)
        let ids = workspace.createSubIssues(parent: parent, titles: items.map(\.title), templateId: templateId)
        if !ids.isEmpty, workspace.canEdit(comment) {
            whenNumbered(ids) { [weak self] in
                guard let self, let body = self.workspace.comments[id]?.body, body == comment.body else { return }
                let mentions = ids.compactMap { self.workspace.issues[$0].map { self.workspace.mention(issue: $0).markdown } }
                if mentions.count == items.count { self.workspace.editComment(id, body: MarkdownBlocks.replaceItems(body, items, with: mentions)) }
            }
        }
        return ids
    }
}
