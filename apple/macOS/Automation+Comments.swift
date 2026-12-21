#if DEBUG
import Foundation
import TangentKit

/// Comment threads, reactions, emoji and following, driven through the same calls the issue
/// detail, the thread cards, the comment menu, the selection bar and Settings › Emoji make. `<n>`
/// is a thread's place on the open issue (oldest first, from 1); `<n>.<i>` is its i-th reply. One
/// verb, `cmt <sub> <args>`:
///
///     cmt open <ISSUE-ID>                       open the issue
///     cmt list                                  each thread: author, body, resolved/answer, inline quote, reactions, replies
///     cmt post <markdown>                       the comment box's send (quoting the description when "Comment" was pressed)
///     cmt resolve <n>[.<i>]                     "Resolve thread", or "Resolve with this reply" / "Mark as answer"
///     cmt reopen <n>                            "Reopen thread"
///     cmt expand <n> | cmt collapse <n>         open or fold a resolved thread
///     cmt focus <n>[.<i>]                       scroll a comment into view and highlight it (as a notification does)
///     cmt react <n>[.<i>]|<emoji>               a comment's reaction capsule or the picker (toggles)
///     cmt react issue|<emoji>                   the reaction row under the description
///     cmt reactions <n>[.<i>]|issue             reactions as the row shows them
///     cmt inline <quoted text>                  select that text in the description and press "Comment"
///     cmt anchors                               inline comments: quote, where it is now, highlighted
///     cmt highlight <k>                         a click on the k-th highlight (from 1): the thread it opens
///     cmt copy-link <n>[.<i>]                   "Copy link" (automated runs never touch the clipboard)
///     cmt open-link <url>                       open a comment link as the system hands it over
///     cmt new-issue <n>[.<i>]                   "New issue from comment": the composer's team, title and text
///     cmt follow-thread <n>                     "Subscribe to thread" / "Unsubscribe from thread"
///     cmt emoji <query>                         what the picker and `:` completion offer (first 12)
///     cmt emoji-add <name>|<png path>           Settings › Emoji: upload and add (admins)
///     cmt emoji-list                            the workspace's emoji
///     cmt followers <ISSUE-ID>[,<ISSUE-ID>…]    who follows, as the followers editor shows them (tick, dash, blank)
///     cmt follow <ISSUE-ID>[,…]|<person>|on|off the followers editor's toggle for one person
///     cmt bulk on|off                           the selection bar's Subscribe / Unsubscribe for the selected issues
///     cmt activity                              My issues › Activity: refresh and list
extension Automation {
    func commentsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "cmt" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: cmt <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")

        func issue(_ ident: String) -> Issue? {
            ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() }
        }
        func issues(_ list: String) -> [String] { list.split(separator: ",").compactMap { issue(String($0))?.id } }
        func openIssue() -> String? { app.openIssueId }
        /// `<n>` a thread, `<n>.<i>` a reply in it.
        func comment(_ ref: String) -> Comment? {
            guard let id = openIssue() else { return nil }
            let p = ref.split(separator: ".").compactMap { Int($0) }
            let roots = ws.topLevelComments(id)
            guard let n = p.first, roots.indices.contains(n - 1) else { return nil }
            let root = roots[n - 1]
            guard p.count > 1 else { return root }
            let rs = ws.replies(to: root.id)
            return rs.indices.contains(p[1] - 1) ? rs[p[1] - 1] : nil
        }
        func name(_ id: String?) -> String { id.flatMap { ws.users[$0]?.name } ?? "-" }
        func reactions(_ t: ReactionTarget) -> String {
            let g = ws.reactionGroups(on: t)
            return g.isEmpty ? "-" : g.map { "\($0.emoji)\($0.count)\($0.mine ? "*" : "")" }.joined(separator: " ")
        }
        func target(_ ref: String) -> ReactionTarget? {
            if ref == "issue" { return openIssue().map(ReactionTarget.issue) }
            return comment(ref).map { .comment($0.id) }
        }
        func one(_ s: String) -> String { s.replacingOccurrences(of: "\n", with: "⏎") }
        func settle() async { try? await Task.sleep(for: .milliseconds(200)) }

        switch sub {
        case "open":
            guard let i = issue(rest) else { return "error unknown issue" }
            app.open(i.id)
            await settle()
            return "ok \(ws.identifier(i))"
        case "list":
            guard let id = openIssue() else { return "error no issue open" }
            let anchors = ws.inlineAnchors(issueId: id)
            return ws.topLevelComments(id).enumerated().map { n, c in
                var s = "\(n + 1). \(name(c.userId)): \(one(c.body))"
                if c.isResolved {
                    let folded = !app.expandedResolved.contains(c.id) && app.focusedCommentId.map { f in f != c.id && ws.comments[f]?.parentId != c.id } ?? true
                    s += " [resolved by \(name(c.resolvedBy))\(ws.answer(of: c.id).map { ", answer: \(one($0.body))" } ?? "")\(folded ? ", folded" : ", open")]"
                }
                if let q = c.anchorQuote {
                    let found = anchors.first { $0.comment.id == c.id }?.range
                    s += " [on \"\(q)\"\(found.map { " at \($0.location)" } ?? " (text changed)")]"
                }
                s += " reactions=\(reactions(.comment(c.id))) replies=[\(ws.replies(to: c.id).map { "\(name($0.userId)): \(one($0.body))\(c.resolvingCommentId == $0.id ? " (answer)" : "")" }.joined(separator: " / "))]"
                return s
            }.joined(separator: "\n").ifEmpty("none")
        case "post":
            guard let id = openIssue(), !rest.isEmpty else { return "error usage: cmt post <markdown> (with an issue open)" }
            let inline = app.inlineDraft?.quote
            guard app.postComment(issueId: id, body: rest.replacingOccurrences(of: "\\n", with: "\n")) != nil else { return "error not posted" }
            await settle()
            return "posted\(inline.map { " on \"\($0)\"" } ?? "") threads=\(ws.topLevelComments(id).count)"
        case "resolve":
            guard let c = comment(rest) else { return "error no such comment" }
            let root = c.parentId ?? c.id
            ws.resolveThread(root, answer: c.parentId == nil ? nil : c.id)
            await settle()
            return "resolved=\(ws.comments[root]?.isResolved == true) answer=\(ws.answer(of: root).map { one($0.body) } ?? "-")"
        case "reopen":
            guard let c = comment(rest) else { return "error no such comment" }
            ws.reopenThread(c.parentId ?? c.id)
            await settle()
            return "resolved=\(ws.comments[c.parentId ?? c.id]?.isResolved == true)"
        case "expand", "collapse":
            guard let c = comment(rest) else { return "error no such comment" }
            if sub == "expand" { app.expandedResolved.insert(c.id) } else { app.expandedResolved.remove(c.id); app.focusedCommentId = nil }
            return "ok"
        case "focus":
            guard let c = comment(rest) else { return "error no such comment" }
            app.focusedCommentId = c.id
            try? await Task.sleep(for: .milliseconds(900))
            return "ok"
        case "react":
            guard f.count == 2, let t = target(f[0]) else { return "error usage: cmt react <n>[.<i>]|issue|<emoji>" }
            ws.toggleReaction(f[1], on: t)
            await settle()
            return reactions(t)
        case "reactions":
            guard let t = target(rest) else { return "error no such target" }
            return reactions(t)
        case "inline":
            // In the editor's live text (it may hold unsaved edits), as a drag selects it.
            guard let id = openIssue(), let text = MarkdownEditorController.named("description")?.text ?? ws.issues[id]?.description else { return "error no issue open" }
            let r = (text as NSString).range(of: rest)
            guard r.location != NSNotFound else { return "error \"\(rest)\" is not in the description" }
            // The same selection a drag makes, then the "Comment" button's action.
            MarkdownEditorController.named("description")?.select(r)
            guard app.startInlineComment(issueId: id, range: r) else { return "error nothing selected" }
            await settle()
            return "ok quoting \"\(app.inlineDraft?.quote ?? "-")\" at \(r.location) saved=\(ws.issues[id]?.description == text)"
        case "anchors":
            guard let id = openIssue() else { return "error no issue open" }
            let all = ws.inlineAnchors(issueId: id)
            let lit = MarkdownEditorController.named("description")?.highlights ?? []
            return all.map { a in
                "\"\(a.comment.anchorQuote ?? "")\" \(a.range.map { "at \($0.location)+\($0.length)" } ?? "text changed")\(a.comment.isResolved ? " resolved" : "")\(a.range.map { lit.contains($0) } == true ? " highlighted" : "")"
            }.joined(separator: " | ").ifEmpty("none")
        case "highlight":
            guard let k = Int(rest), let c = MarkdownEditorController.named("description"), c.highlights.indices.contains(k - 1) else { return "error no such highlight" }
            c.onHighlightClick?(k - 1)
            await settle()
            return "focused=\(app.focusedCommentId.flatMap { ws.comments[$0] }.map { one($0.body) } ?? "-")"
        case "copy-link":
            guard let c = comment(rest) else { return "error no such comment" }
            return app.copyCommentLink(c.id)
        case "open-link":
            guard let url = URL(string: rest) else { return "error bad url" }
            app.focusedCommentId = nil
            app.handle(url)
            await settle()
            return "issue=\(app.openIssueId.flatMap { ws.issues[$0] }.map(ws.identifier) ?? "-") focused=\(app.focusedCommentId.flatMap { ws.comments[$0] }.map { one($0.body) } ?? "-")"
        case "new-issue":
            guard let c = comment(rest) else { return "error no such comment" }
            app.newIssue(fromComment: c.id)
            guard let d = app.newIssue else { return "error no composer" }
            return "team=\(ws.teams[d.teamId]?.key ?? "-") title=\(d.title) description=\(one(d.description))"
        case "follow-thread":
            guard let c = comment(rest) else { return "error no such comment" }
            ws.toggleThreadFollow(c.parentId ?? c.id)
            await settle()
            return ws.followsThread(c.id) ? "following" : "not following"
        case "emoji":
            return ws.emojiChoices(matching: rest, limit: 12).map { "\($0.value)\($0.isCustom ? "(custom)" : ""):\($0.name)" }.joined(separator: " ")
        case "emoji-add":
            guard f.count == 2 else { return "error usage: cmt emoji-add <name>|<path>" }
            let url = URL(fileURLWithPath: (f[1] as NSString).expandingTildeInPath)
            guard let data = try? Data(contentsOf: url) else { return "error cannot read \(f[1])" }
            if let e = await app.addCustomEmoji(name: f[0], data: data, filename: url.lastPathComponent) { return "error \(e)" }
            try? await Task.sleep(for: .milliseconds(600))
            return "ok \(ws.sortedCustomEmoji.map(\.shortcode).joined(separator: " "))\(ws.lastError.map { " lastError=\($0)" } ?? "")"
        case "emoji-list":
            return ws.sortedCustomEmoji.map { "\($0.shortcode) \($0.url) by \(name($0.creatorId))" }.joined(separator: " | ").ifEmpty("none")
        case "followers":
            let ids = issues(rest)
            guard !ids.isEmpty else { return "error unknown issues" }
            return ws.possibleFollowers(ids).map { u in
                let s = ws.followState(ids, userId: u.id)
                return "[\(s == .all ? "x" : s == .some ? "-" : " ")] \(u.name)"
            }.joined(separator: " ")
        case "follow":
            guard f.count == 3 else { return "error usage: cmt follow <ISSUE-ID>[,…]|<person>|on|off" }
            let ids = issues(f[0])
            guard let u = ws.users.values.first(where: { $0.name.lowercased().hasPrefix(f[1].lowercased()) }) else { return "error unknown person" }
            ws.setFollowing(ids, f[2] == "on", userId: u.id)
            await settle()
            return "\(u.name): \(ws.followState(ids, userId: u.id))"
        case "bulk":
            let ids = app.selection
            guard !ids.isEmpty else { return "error nothing selected" }
            ws.setFollowing(ids, rest == "on")
            await settle()
            return "\(ids.count) selected, me: \(ws.followState(ids))"
        case "activity":
            if app.destination != .myIssues { app.go(.myIssues) }
            app.setMyTab(.activity)
            try? await Task.sleep(for: .milliseconds(600))
            return "tab=\(app.myTab.rawValue) ids=\(app.myActivityIds.compactMap { ws.issues[$0] }.map(ws.identifier).joined(separator: ","))"
        default:
            return "error unknown cmt command '\(sub)'"
        }
    }
}

private extension String {
    func ifEmpty(_ fallback: String) -> String { isEmpty ? fallback : self }
}
#endif
