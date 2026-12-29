#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Documents, driven through the same calls the Documents page, the page's menus, the share sheet
/// and the comment box make (DocumentViews.swift). Pages are named by title (the first match);
/// a place is `private`, `workspace`, `team <KEY>`, `project <name>`, `initiative <name>` or
/// `issue <KEY-n>`. One verb, `doc <sub> <args>`:
///
///     doc list [recent|mine|shared|workspace]        the Documents page on that tab; prints its rows (indented by level)
///     doc new <title>[|<place>]               "New page" / a Documents section's "New document" (opens it)
///     doc sub <parent>|<title>                the page menu's "New sub-page" (opens it)
///     doc open <title>                        open a page
///     doc rename <title>|<new title>          the title field
///     doc body <title>|<markdown>             replace the body (the editor's text, saved as on end of editing)
///     doc move <title>|<place>                the place menu ("Who sees this page")
///     doc reparent <title>|<parent>           the page menu's "Move to…"
///     doc detach <title>                      the page menu's "Detach from parent page"
///     doc delete <title>                      the page menu's "Delete page"
///     doc share <title>|<person>|edit|view    the share sheet's "Add people…" with that access
///     doc access <title>|<person>|edit|view   a share's access menu
///     doc unshare <title>|<person>            a share's "Remove" (or "Leave" for my own)
///     doc sheet <title>|on|off                open or close the share sheet
///     doc follow <title>[|<person>]           Follow / Unfollow (toggles), or "Add a follower"
///     doc comment <title>|<markdown>[|<quote>]  the comment box; with a quote, select it in the body and click "Comment" first
///     doc reply <title>|<n>|<markdown>        "Leave a reply…" on thread n (oldest first, resolved included)
///     doc resolve <title>|<n>                 the thread's resolve button, or Reopen when resolved
///     doc resolved <title>|on|off             "Show resolved" / "Hide resolved"
///     doc inbox                               the inbox, opening my newest page alert (a row click); prints them all
///     doc focus <title>|<n>                   bring thread n into view, as an alert about it does
///     doc threads <title>                     each thread: author, quote, body, replies, resolved
///     doc info <title>                        place, parent, level, rights, shares, followers, sub-pages, references
///     doc search <query>                      the search page's Documents tab
///     doc link <initiative>|<url>|<label>     an initiative's Resources "Add" (INIT-11); prints its links
extension Automation {
    func documentsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "doc" else { return nil }
        let ws = app.workspace
        let ui = DocumentsUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: doc <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")

        func page(_ title: String) -> TangentKit.Document? {
            ws.documents.values.filter { $0.title.lowercased() == title.lowercased() || $0.id == title }.sorted { $0.createdAt < $1.createdAt }.first
        }
        func user(_ name: String) -> User? { ws.users.values.first { $0.name.lowercased() == name.lowercased() || $0.email?.lowercased() == name.lowercased() } }
        func place(_ s: String) -> DocumentPlace? {
            let p = s.split(separator: " ", maxSplits: 1).map(String.init)
            let what = p.count > 1 ? p[1] : ""
            switch p.first?.lowercased() {
            case "private", "personal": return .personal
            case "workspace": return .workspace
            case "team": return ws.teams.values.first { $0.key.lowercased() == what.lowercased() }.map { .team($0.id) }
            case "project": return ws.projects.values.first { $0.name.lowercased() == what.lowercased() }.map { .project($0.id) }
            case "initiative": return ws.initiatives.values.first { $0.name.lowercased() == what.lowercased() }.map { .initiative($0.id) }
            case "issue": return ws.issue(forKey: what).map { .issue($0.id) }
            default: return nil
            }
        }
        func line(_ d: TangentKit.Document, depth: Int = 0) -> String {
            let p = ws.place(ofDocument: d.id)
            return String(repeating: "  ", count: depth) + "\(d.title) [\(ws.placeTitle(p))] by \(ws.author(d.creatorId, agent: d.agentId)?.signature ?? "-")"
        }
        func threads(_ d: TangentKit.Document) -> [Comment] { ws.documentThreads(d.id, includeResolved: true) }
        func thread(_ d: TangentKit.Document, _ n: String) -> Comment? {
            guard let k = Int(n), k >= 1 else { return nil }
            let all = threads(d)
            return all.indices.contains(k - 1) ? all[k - 1] : nil
        }

        switch sub {
        case "list":
            if let t = DocumentsTab(rawValue: f[0].isEmpty ? "recent" : f[0]) { ui.tab = t }
            app.go(.documents)
            let rows = ws.documents(in: ui.tab).flatMap { ws.tree(of: $0.id) }.map { line($0.document, depth: $0.depth) }
            return "\(ui.tab.title): " + (rows.isEmpty ? "(empty)" : rows.joined(separator: "\n"))
        case "new":
            let where_ = f.count > 1 ? place(f[1]) : .personal
            guard let where_ else { return "error no such place \(f[1])" }
            guard let id = ws.createDocument(title: f[0], place: where_) else { return "error could not create" }
            app.go(.document(id))
            return "ok \(id) \(ws.placeTitle(where_))"
        case "sub":
            guard f.count > 1, let p = page(f[0]) else { return "error usage: doc sub <parent>|<title>" }
            guard let id = ws.createDocument(title: f[1], parentId: p.id) else { return "error no room under \(p.title) (level \(ws.level(ofDocument: p.id)) of \(TangentKit.Document.maxDepth)) or view only" }
            app.go(.document(id))
            return "ok \(id) level \(ws.level(ofDocument: id))"
        case "open":
            guard let d = page(rest) else { return "error no page \(rest)" }
            app.go(.document(d.id))
            return "ok \(line(d))"
        case "rename":
            guard f.count > 1, let d = page(f[0]) else { return "error usage" }
            ws.renameDocument(d.id, f[1])
            return "ok"
        case "body":
            guard f.count > 1, let d = page(f[0]) else { return "error usage" }
            guard ws.canEditDocument(d.id) else { return "error view only" }
            ws.setDocumentBody(d.id, f[1...].joined(separator: "|").replacingOccurrences(of: "\\n", with: "\n"))
            return "ok"
        case "move":
            guard f.count > 1, let d = page(f[0]), let p = place(f[1]) else { return "error usage: doc move <title>|<place>" }
            guard ws.canMoveDocument(d.id), d.parentId == nil else { return "error cannot move (sub-page, view only, or a guest on someone else's page)" }
            ws.moveDocument(d.id, to: p)
            return "ok \(ws.placeTitle(ws.place(ofDocument: d.id)))"
        case "reparent":
            guard f.count > 1, let d = page(f[0]), let p = page(f[1]) else { return "error usage" }
            let candidates = ws.parentCandidates(forDocument: d.id).map(\.title)
            guard candidates.contains(p.title) else { return "error not offered; Move to… lists: \(candidates.joined(separator: ", "))" }
            ws.reparentDocument(d.id, under: p.id)
            return "ok level \(ws.level(ofDocument: d.id))"
        case "detach":
            guard let d = page(rest) else { return "error no page" }
            ws.detachDocument(d.id)
            return "ok \(ws.placeTitle(ws.place(ofDocument: d.id)))"
        case "delete":
            guard let d = page(rest) else { return "error no page" }
            ws.deleteDocument(d.id)
            if app.destination == .document(d.id) { app.go(.documents) }
            return "ok"
        case "share", "access":
            guard f.count > 2, let d = page(f[0]), let u = user(f[1]), let a = DocumentAccess(rawValue: f[2]) else { return "error usage: doc \(sub) <title>|<person>|edit|view" }
            guard ws.canShareDocument(d.id) else { return "error you cannot change sharing on this page" }
            if sub == "share" { ui.sharing = d.id; return ws.shareDocument(d.id, with: u.id, access: a) == nil ? "error not shared" : "ok" }
            guard let s = ws.shares(ofDocument: d.id).first(where: { $0.userId == u.id }) else { return "error not shared with \(u.name)" }
            ws.setShareAccess(s.id, a)
            return "ok"
        case "unshare":
            guard f.count > 1, let d = page(f[0]), let u = user(f[1]), let s = ws.shares(ofDocument: d.id).first(where: { $0.userId == u.id }) else { return "error usage" }
            ws.removeShare(s.id)
            return "ok"
        case "sheet":
            guard let d = page(f[0]) else { return "error no page" }
            if f.count > 1 && f[1] == "off" { ui.sharing = nil } else { app.go(.document(d.id)); ui.sharing = d.id }
            return "ok"
        case "follow":
            guard let d = page(f[0]) else { return "error no page" }
            if f.count > 1 {
                guard let u = user(f[1]) else { return "error no person" }
                ws.setFollowingDocument(d.id, true, userId: u.id)
            } else {
                ws.setFollowingDocument(d.id, !ws.followsDocument(d.id))
            }
            return "ok followers: " + ws.documentFollowers(d.id).map(\.name).joined(separator: ", ")
        case "comment":
            guard f.count > 1, let d = page(f[0]) else { return "error usage" }
            app.go(.document(d.id))
            try? await Task.sleep(for: .milliseconds(250))
            if f.count > 2 {
                guard let c = MarkdownEditorController.named(DocumentPage.bodyEditor) else { return "error body editor not on screen" }
                let r = (c.text as NSString).range(of: f[2])
                guard r.location != NSNotFound else { return "error quote not in the page" }
                c.select(r)
                guard ui.startInlineComment(ws, documentId: d.id, range: r) else { return "error could not start an inline comment" }
            }
            guard let id = ui.post(ws, documentId: d.id, body: f[1]) else { return "error not posted" }
            return "ok \(id)"
        case "reply":
            guard f.count > 2, let d = page(f[0]), let t = thread(d, f[1]) else { return "error usage" }
            return ws.reply(to: t.id, body: f[2]).map { "ok \($0)" } ?? "error"
        case "resolve":
            guard f.count > 1, let d = page(f[0]), let t = thread(d, f[1]) else { return "error usage" }
            if t.isResolved { ws.reopenThread(t.id) } else { ws.resolveThread(t.id) }
            return "ok"
        case "resolved":
            guard f.count > 1, let d = page(f[0]) else { return "error usage" }
            if f[1] == "on" { ui.showResolved.insert(d.id) } else { ui.showResolved.remove(d.id) }
            return "ok"
        case "inbox":
            app.go(.inbox)
            let mine = ws.notifications.values.filter { $0.documentId != nil && $0.deletedAt == nil }.sorted { $0.createdAt > $1.createdAt }
            guard let first = mine.first else { return "no page alerts" }
            app.openNotification(first.id)
            try? await Task.sleep(for: .milliseconds(500))
            return mine.map { n in "\(n.kind.title): " + (ws.projectSentence(n) ?? "") }.joined(separator: "\n")
        case "focus":
            guard f.count > 1, let d = page(f[0]), let t = thread(d, f[1]) else { return "error usage" }
            app.go(.document(d.id))
            app.focusedCommentId = t.id
            try? await Task.sleep(for: .milliseconds(700))
            return "ok"
        case "threads":
            guard let d = page(rest) else { return "error no page" }
            return threads(d).enumerated().map { i, c in
                let who = ws.author(c.userId, agent: c.agentId)?.signature ?? "-"
                let q = c.anchorQuote.map { " on “\($0)”" } ?? ""
                let replies = ws.replies(to: c.id).map { r in (ws.author(r.userId, agent: r.agentId)?.signature ?? "-") + ": " + r.body }
                return "\(i + 1). \(who)\(q): \(c.body)" + (replies.isEmpty ? "" : " | replies: " + replies.joined(separator: "; ")) + (c.isResolved ? " [resolved]" : "")
            }.joined(separator: "\n")
        case "info":
            guard let d = page(rest) else { return "error no page" }
            let refs = ws.references(toDocument: d.id).map { r -> String in
                switch r {
                case .issue(let id): return ws.issues[id].map(ws.identifier) ?? id
                case .document(let id): return "page " + (ws.documents[id]?.title ?? id)
                case .comment(let id): return "comment " + id
                }
            }
            return [
                "place: \(ws.placeTitle(ws.place(ofDocument: d.id)))",
                "parent: \(d.parentId.flatMap { ws.documents[$0]?.title } ?? "-")",
                "level: \(ws.level(ofDocument: d.id))",
                "edit: \(ws.canEditDocument(d.id)) share: \(ws.canShareDocument(d.id))",
                "shares: " + ws.shares(ofDocument: d.id).map { "\(ws.users[$0.userId]?.name ?? "-") (\($0.access.rawValue))" }.joined(separator: ", "),
                "followers: " + ws.documentFollowers(d.id).map(\.name).joined(separator: ", "),
                "sub-pages: " + ws.subPages(of: d.id).map(\.title).joined(separator: ", "),
                "referenced in: " + refs.joined(separator: ", "),
            ].joined(separator: "\n")
        case "search":
            app.go(.search)
            app.searchQuery = rest
            app.searchKind = .documents
            return ws.searchDocuments(rest).map(\.title).joined(separator: ", ")
        case "link":
            guard f.count > 1, let i = ws.initiatives.values.first(where: { $0.name.lowercased() == f[0].lowercased() }) else { return "error usage: doc link <initiative>|<url>|<label>" }
            ws.addInitiativeLink(initiativeId: i.id, url: f[1], label: f.count > 2 ? f[2] : nil)
            return ws.links(ofInitiative: i.id).map { "\($0.label) \($0.url)" }.joined(separator: ", ")
        default:
            return "error unknown doc command \(sub)"
        }
    }
}
#endif
