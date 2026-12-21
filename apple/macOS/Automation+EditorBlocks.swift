#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Editor blocks (tables, sections, callouts, code, diagrams, dates, mentions, previews, video
/// time codes) and the selection toolbar, through the same controller calls the keys, clicks,
/// menus and toolbar buttons make. Never touches the clipboard or sends input events. One verb,
/// `blocks <editor> <sub> <args>` (`<editor>` as in `editor`: description, comment, new-description…):
///
///     blocks <e> caret-end | caret-after <text> | select-text <text>   move the caret or select (\n for newlines)
///     blocks <e> insert table|toggle|callout|mermaid|date   the slash-menu item at the caret
///     blocks <e> table above|below|left|right|delete-row|delete-column|append-row|append-column
///     blocks <e> table sort <col from 0|-> asc|desc         the table menu's sort (- = the caret's column)
///     blocks <e> cell <row> <col> [<table from 1>]          select a cell's text (row 0 is the header)
///     blocks <e> pick <row> <col> [<table>]                 ⌘-click: add that cell to the selection
///     blocks <e> tab | backtab                              Tab / Shift-Tab in a table
///     blocks <e> paste <text>                               what a paste of that text does (\t tab, \n newline)
///     blocks <e> embed-choice preview|link|escape           the choice shown after pasting a supported address (escape: Esc)
///     blocks <e> toggle <n>                                 a click on the n-th section's chevron (from 1)
///     blocks <e> callout color <name|#hex> | icon <emoji>   the callout menu at the caret
///     blocks <e> checklist                                  ⌘⇧9 on the selected lines
///     blocks <e> cmd-return                                 ⌘↩: tick the checklist item (cascading) or leave the code block
///     blocks <e> highlight                                  ⇧⌘H
///     blocks <e> wrap-all bold|italic|code|strike|underline ⌘B… on every selected range (picked cells)
///     blocks <e> selection                                  the selected ranges and their text
///     blocks <e> toolbar                                    hidden, or where it is and its buttons
///     blocks <e> toolbar <button> [template name]           bold|italic|strike|underline|code|highlight|link|comment|new-issue|sub-issues
///     blocks <e> click-time <n>                             a click on the n-th video time code (from 1)
///     blocks <e> player                                     each video's current time
///     blocks <e> click-link <n>                             a click on the n-th Markdown link in the text
///     blocks <e> click-url <url>                            a click on a link to that address (a `#t=` link seeks)
///     blocks <e> time-link                                  "Copy link to the video at this moment", returned instead of copied
///     blocks <e> paste-time-link                            that link pasted at the caret
///     blocks <e> blocks                                     what the editor shows: tables, sections, callouts, diagrams, previews
///     blocks <e> mermaid                                    each ```mermaid block: source shown or hidden, and where its diagram is
///     blocks <e> click-diagram <n>                          a click on the n-th diagram (from 1): the caret goes into its source
///     blocks <e> diagrams                                   waits (up to 15 s) until Mermaid has drawn every diagram, then each one's type and size
///     blocks <e> previews                                   waits for the server's previews, then each one: kind, title, image, player
///     blocks <e> arrow left|right [n]                       the text view's moveLeft/moveRight n times (where the caret stops near chips)
///     blocks <e> delete backward|forward                    the Delete command at the caret (next to a chip it takes the whole chip)
///     blocks <e> click-at <offset>                          a click putting the caret at that text offset (where it lands)
///     blocks <e> focus | blur                               give the editor keyboard focus, or take it away
///     blocks <e> metrics                                    the editor's frame height against its laid-out text and media
///     blocks <e> chips                                      each issue/project/page mention: the stored label → what the chip shows
///     blocks <e> menu                                       the open pop-up menu's items
///     blocks composer                                       the open composer's title, description and source selection
///     blocks add-pr <ISSUE-ID> <url> <title>                attach a pull request link (what the GitHub connection records)
///     blocks comment-subissues <n> [template name]          a comment's "Create sub-issues from comment" (n-th on the open issue)
extension Automation {
    func editorBlocksVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "blocks" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 2).map(String.init)
        if words.first == "composer" {
            guard let d = app.newIssue else { return "closed" }
            return "title=\(d.title) | description=\(d.description.replacingOccurrences(of: "\n", with: "\\n")) | from=\(d.fromSelection.map { "\($0.editor ?? "-")@\($0.range.location),\($0.range.length)" } ?? "-")"
        }
        if words.first == "add-pr" {
            let p = arg.split(separator: " ", maxSplits: 3).map(String.init)
            guard p.count == 4, let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == p[1].lowercased() }) else { return "error usage: blocks add-pr <ISSUE-ID> <url> <title>" }
            return ws.addLink(issueId: issue.id, url: p[2], title: p[3], kind: .pullRequest)
        }
        if words.first == "comment-subissues" {
            guard let issue = app.openIssueId, words.count > 1, let n = Int(words[1]) else { return "error usage: blocks comment-subissues <n> [template]" }
            let roots = ws.comments(for: issue).filter { $0.parentId == nil }
            guard roots.indices.contains(n - 1) else { return "error no comment \(n)" }
            let template = words.count > 2 ? ws.templates.values.first { $0.name.lowercased() == words[2].lowercased() }?.id : nil
            let ids = app.subIssues(fromComment: roots[n - 1].id, templateId: template)
            return "created " + ids.compactMap { ws.issues[$0].map { "\(ws.identifier($0)) \($0.title)" } }.joined(separator: " | ")
        }
        guard words.count >= 2, let c = MarkdownEditorController.named(words[0]), let view = c.view else { return "error no editor '\(words.first ?? "")' on screen" }
        let rest = words.count > 2 ? words[2] : ""
        let args = rest.split(separator: " ").map(String.init)
        func table(_ k: Int) -> MarkdownBlocks.Table? {
            let all = MarkdownBlocks.tables(in: view.markdown)
            return all.indices.contains(k - 1) ? all[k - 1] : nil
        }
        func cell(_ a: [String]) -> NSRange? {
            guard a.count >= 2, let r = Int(a[0]), let col = Int(a[1]), let t = table(a.count > 2 ? Int(a[2]) ?? 1 : 1),
                  t.cells.indices.contains(r), t.cells[r].indices.contains(col) else { return nil }
            return t.cells[r][col]
        }
        switch words[1] {
        case "caret-end": view.setSelection(NSRange(location: (view.markdown as NSString).length, length: 0))
        case "caret-after", "select-text":
            let r = (view.markdown as NSString).range(of: rest.replacingOccurrences(of: "\\n", with: "\n"))
            guard r.location != NSNotFound else { return "error no '\(rest)' in the text" }
            view.setSelection(words[1] == "select-text" ? r : NSRange(location: NSMaxRange(r), length: 0))
        case "insert":
            let map: [String: MarkdownBlock] = ["table": .table, "toggle": .toggle, "callout": .callout, "mermaid": .mermaid, "date": .date]
            guard let b = map[rest] else { return "error insert table|toggle|callout|mermaid|date" }
            c.insertBlock(b)
        case "table":
            let ops: [String: MarkdownBlocks.TableEdit] = ["above": .rowAbove, "below": .rowBelow, "left": .columnLeft, "right": .columnRight,
                                                          "delete-row": .deleteRow, "delete-column": .deleteColumn, "append-row": .appendRow, "append-column": .appendColumn]
            if args.first == "sort", args.count == 3 {
                guard c.tableEdit(.sort(column: Int(args[1]), ascending: args[2] != "desc")) else { return "error caret not in a table" }
            } else {
                guard let op = ops[rest] else { return "error unknown table op '\(rest)'" }
                guard c.tableEdit(op) else { return "error caret not in a table (or that would remove the header)" }
            }
        case "cell":
            guard let r = cell(args) else { return "error no such cell" }
            view.setSelection(r)
        case "pick":
            guard let r = cell(args) else { return "error no such cell" }
            guard c.pickCell(at: r.location) else { return "error not a cell" }
            return "selected " + view.selectionRanges.map { (view.markdown as NSString).substring(with: $0) }.joined(separator: " | ")
        case "tab", "backtab":
            guard let e = MarkdownBlocks.nextCell(view.markdown, selection: view.selection, backward: words[1] == "backtab") else { return "error caret not in a table" }
            view.applyEdit(e)
        case "paste":
            let text = rest.replacingOccurrences(of: "\\t", with: "\t").replacingOccurrences(of: "\\n", with: "\n")
            if !c.pasteBlocks(text) {
                let ns = view.markdown as NSString
                view.applyEdit(MarkdownEdit(ns.replacingCharacters(in: view.selection, with: text), NSRange(location: view.selection.location + (text as NSString).length, length: 0)))
                return "pasted as text"
            }
            return c.slash.map { "pasted; menu: " + $0.items.map(\.title).joined(separator: " | ") } ?? "pasted"
        case "embed-choice":
            guard let s = c.slash, s.sticky else { return "error no paste choice open" }
            if rest == "escape" { c.dismissEmbedChoice() } else { c.pick(.embedChoice(rest != "link")) }
        case "diagrams":
            for _ in 0..<150 where MermaidRenderer.shared.isWorking { try? await Task.sleep(for: .milliseconds(100)) }
            try? await Task.sleep(for: .milliseconds(200))
            let list = view.blockViews.sorted(by: { $0.key < $1.key }).compactMap { k, v in (v as? DiagramView).map { "\(k) \(Int($0.frame.width))x\(Int($0.frame.height)) \($0.summary)" } }
            return (list.isEmpty ? ["no diagrams"] : list).joined(separator: " | ") + " | mermaid renders=\(MermaidRenderer.shared.renderCount)"
        case "previews":
            for _ in 0..<80 where MarkdownBlocks.linkEmbeds(in: view.markdown).contains(where: { RichEmbedCache.shared.isLoading($0.url) }) { try? await Task.sleep(for: .milliseconds(100)) }
            try? await Task.sleep(for: .milliseconds(300))
            var out: [String] = []
            for (k, v) in view.blockViews.sorted(by: { $0.key < $1.key }) {
                if let r = v as? RichEmbedView { out.append("\(k) \(r.embed?.provider.rich?.rawValue ?? "-") \(r.summary)") }
                if let card = v as? LinkCardView, let e = card.embed { out.append("\(k) card \(e.provider.title): \(card.title)") }
            }
            return out.isEmpty ? "no previews" : out.joined(separator: " | ")
        case "arrow":
            let n = args.count > 1 ? Int(args[1]) ?? 1 : 1
            var stops: [Int] = []
            for _ in 0..<n {
                // The text view's own arrow-key actions, which ask its delegate where to stop.
                if args.first == "left" { view.moveLeft(nil) } else { view.moveRight(nil) }
                stops.append(view.selectedRange().location)
            }
            return "caret " + stops.map(String.init).joined(separator: " → ")
        case "delete":
            // The text view's own Delete command, as a key press sends it (its delegate decides).
            view.doCommand(by: rest == "forward" ? #selector(NSResponder.deleteForward(_:)) : #selector(NSResponder.deleteBackward(_:)))
            return "caret \(view.selectedRange().location) | " + view.markdown.replacingOccurrences(of: "\n", with: "\\n")
        case "click-at":
            guard let at = Int(rest) else { return "error usage: blocks <e> click-at <offset>" }
            view.setSelectedRange(view.selectionToChange(NSRange(location: at, length: 0), from: nil))
            return "caret \(view.selectedRange().location)"
        case "toggle":
            guard let n = Int(rest), let t = MarkdownBlocks.toggles(in: view.markdown).dropFirst(n - 1).first else { return "error no section \(rest)" }
            guard c.toggleSection(at: t.head.location, index: n - 1) else { return "error" }
            let now = MarkdownBlocks.toggles(in: view.markdown)
            return now.indices.contains(n - 1) ? ((view.styleRef.toggleOverrides[n - 1] ?? now[n - 1].isOpen) ? "open" : "closed") : "ok"
        case "callout":
            guard args.count == 2 else { return "error callout color <c> | icon <emoji>" }
            let ok = args[0] == "color" ? c.styleCallout(color: args[1]) : c.styleCallout(icon: args[1])
            if !ok { return "error caret not in a callout" }
        case "checklist": c.checklistLines()
        case "cmd-return": if !c.commandReturn() { return "nothing (not a checklist item or code block)" }
        case "highlight": c.highlight()
        case "wrap-all":
            let m: [String: (String, String)] = ["bold": ("**", "**"), "italic": ("*", "*"), "code": ("`", "`"), "strike": ("~~", "~~"),
                                                 "underline": (MarkdownEditing.underline.open, MarkdownEditing.underline.close)]
            guard let w = m[rest] else { return "error wrap-all bold|italic|code|strike|underline" }
            c.wrapAll(open: w.0, close: w.1)
        case "selection":
            return view.selectionRanges.map { "\($0.location),\($0.length)=\((view.markdown as NSString).substring(with: $0))" }.joined(separator: " | ")
        case "toolbar":
            c.selectionChanged()
            guard let r = c.toolbar else { return "hidden" }
            if rest.isEmpty {
                var buttons = ["bold", "italic", "strike", "underline", "code", "highlight", "link"]
                if EditorBlockHooks.comment != nil, c.name == "description" { buttons.append("comment") }
                if EditorBlockHooks.createIssue != nil { buttons.append("new-issue") }
                if c.issueId != nil { buttons.append("sub-issues(" + (["no template"] + EditorBlockHooks.templates(c.issueId!).map(\.name)).joined(separator: ", ") + ")") }
                return "shown at \(Int(r.minX)),\(Int(r.minY)): " + buttons.joined(separator: " ")
            }
            switch args[0] {
            case "bold": c.wrapAll(open: "**", close: "**")
            case "italic": c.wrapAll(open: "*", close: "*")
            case "strike": c.wrapAll(open: "~~", close: "~~")
            case "underline": c.wrapAll(open: MarkdownEditing.underline.open, close: MarkdownEditing.underline.close)
            case "code": c.wrapAll(open: "`", close: "`")
            case "highlight": c.highlight()
            case "link": c.link()
            case "comment": EditorBlockHooks.comment?(c)
            case "new-issue": EditorBlockHooks.createIssue?(c)
            case "sub-issues":
                let name = args.dropFirst().joined(separator: " ").lowercased()
                let template = name.isEmpty ? nil : c.issueId.flatMap { id in EditorBlockHooks.templates(id).first { $0.name.lowercased() == name }?.id }
                if !name.isEmpty, template == nil { return "error no template '\(name)'" }
                let before = c.issueId.map { ws.subIssues(of: $0).count } ?? 0
                EditorBlockHooks.createSubIssues?(c, template)
                let after = c.issueId.map { ws.subIssues(of: $0) } ?? []
                return "sub-issues \(before) -> \(after.count): " + after.map { "\(ws.identifier($0)) \($0.title)" }.joined(separator: " | ")
            default: return "error unknown toolbar button '\(args[0])'"
            }
        case "click-time":
            guard let n = Int(rest), let t = MarkdownBlocks.timeCodes(in: view.markdown).dropFirst(n - 1).first else { return "error no time code \(rest)" }
            _ = view.blockLink(URL(string: "tangent://seek/\(t.seconds)")!, at: t.range.location)
            try? await Task.sleep(for: .milliseconds(400))
            return "clicked \((view.markdown as NSString).substring(with: t.range)); " + player(view)
        case "player": return player(view)
        case "click-link":
            // A click on the n-th Markdown link (images excluded).
            let re = try! NSRegularExpression(pattern: #"(?<!!)\[[^\]\n]+\]\(([^)\s]+)\)"#)
            let ms = re.matches(in: view.markdown, range: NSRange(location: 0, length: (view.markdown as NSString).length))
            guard let n = Int(rest), ms.indices.contains(n - 1), let u = URL(string: (view.markdown as NSString).substring(with: ms[n - 1].range(at: 1))) else { return "error no link \(rest)" }
            guard view.blockLink(u, at: ms[n - 1].range.location) else { return "not handled" }
            try? await Task.sleep(for: .milliseconds(400))
            return "clicked \(u.absoluteString); " + player(view)
        case "click-url":
            guard let u = URL(string: rest) else { return "error bad url" }
            let r = (view.markdown as NSString).range(of: rest)
            guard view.blockLink(u, at: r.location == NSNotFound ? 0 : r.location) else { return "not handled" }
            try? await Task.sleep(for: .milliseconds(400))
            return player(view)
        case "time-link": return view.videoTimeLink() ?? "error no video"
        case "paste-time-link":
            // The copied link pasted at the caret, without the clipboard.
            guard let link = view.videoTimeLink() else { return "error no video" }
            let ns = view.markdown as NSString
            view.applyEdit(MarkdownEdit(ns.replacingCharacters(in: view.selection, with: link), NSRange(location: view.selection.location + (link as NSString).length, length: 0)))
            return link
        case "mermaid":
            let text = view.markdown, ns = text as NSString
            let diagrams = view.blockViews.values.compactMap { $0 as? DiagramView }
            let list = MarkdownBlocks.mermaidBlocks(in: text).enumerated().map { n, f -> String in
                let state = f.close == nil ? "open (being typed)" : view.mermaidHidden.contains(f.open.location) ? "hidden" : "shown"
                let first = ns.substring(with: f.body).split(separator: "\n").first.map(String.init) ?? ""
                let d = diagrams.first { $0.fenceOpen == f.open.location }.map { " diagram at y=\(Int($0.frame.minY)) \(Int($0.frame.width))x\(Int($0.frame.height))" } ?? ""
                return "#\(n + 1) '\(first)' source \(state)\(d)"
            }
            return (list.isEmpty ? ["no diagrams"] : list).joined(separator: " | ") + " | focus=\(view.hasFocus) caret=\(view.selectedRange().location)"
        case "click-diagram":
            let blocks = MarkdownBlocks.mermaidBlocks(in: view.markdown).filter { $0.close != nil }
            guard let n = Int(rest), blocks.indices.contains(n - 1) else { return "error usage: blocks <e> click-diagram <n from 1>" }
            return view.revealMermaid(at: blocks[n - 1].open.location) ? "ok caret=\(view.selectedRange().location)" : "read-only: the diagram stays"
        case "metrics":
            // The editor's frame against its laid-out text and media, to check they agree.
            guard let lm = view.layoutManager, let tc = view.textContainer else { return "error no layout" }
            lm.ensureLayout(for: tc)
            let used = lm.usedRect(for: tc).height + view.textContainerInset.height * 2
            let media = view.layoutEmbeds()
            var lines: [String] = []
            var g = 0
            while g < lm.numberOfGlyphs, lines.count < 4 {
                var r = NSRange()
                let rect = lm.lineFragmentRect(forGlyphAt: g, effectiveRange: &r)
                let chars = lm.characterRange(forGlyphRange: r, actualGlyphRange: nil)
                let text = (view.string as NSString).substring(with: chars).prefix(20).replacingOccurrences(of: "\n", with: "⏎")
                lines.append("y=\(Int(rect.minY)) h=\(Int(rect.height)) '\(text)'")
                g = NSMaxRange(r)
            }
            return "frame=\(Int(view.frame.height)) text=\(Int(used)) media=\(Int(media)) flipped=\(view.superview?.isFlipped == true) revealing=\(view.styleRef.revealing.map { "\($0.location),\($0.length)" } ?? "-") inset=\(Int(view.textContainerInset.height)) win=\(view.convert(view.bounds, to: nil).integral) bounds=\(view.bounds.integral) super=\(view.superview.map { "\(type(of: $0)) \($0.frame.integral)" } ?? "-") frame=\(view.frame.integral) hostwin=\(view.superview.map { $0.convert($0.bounds, to: nil).integral } ?? .zero) lines: \(lines.joined(separator: " | "))"
        case "focus": c.focus(); view.updateMermaidReveal()
        case "blur": c.blur(); view.updateMermaidReveal()
        case "chips":
            let text = view.markdown, ns = text as NSString
            let list = MarkdownBlocks.mentionChips(in: text).map { chip -> String in
                let stored = ns.substring(with: chip.label)
                guard let info = EditorBlockHooks.mentionChip(chip, text) else { return "\(chip.kind.rawValue) '\(stored)' (stored text)" }
                var icon = info.state.map { " [\($0.name)]" } ?? ""
                if case .pullRequest(let state)? = info.display.icon { icon = " [\(state)]" }
                return "\(chip.kind.rawValue) '\(stored)' → '\(info.display.text)'\(icon)"
            }
            return list.isEmpty ? "no mentions" : list.joined(separator: " | ")
        case "blocks":
            let text = view.markdown
            var out: [String] = []
            for t in MarkdownBlocks.tables(in: text) { out.append("table \(t.rows.count)x\(t.rows.first?.count ?? 0) [\(t.rows.map { $0.joined(separator: ",") }.joined(separator: "; "))]") }
            for (n, t) in MarkdownBlocks.toggles(in: text).enumerated() {
                out.append("section '\((text as NSString).substring(with: t.title))' \((view.styleRef.toggleOverrides[n] ?? t.isOpen) ? "open" : "closed")")
            }
            for co in MarkdownBlocks.callouts(in: text) { out.append("callout \(co.kind.rawValue) color=\(co.color) icon=\(co.icon)") }
            for f in MarkdownBlocks.fences(in: text) { out.append("code \(f.language.isEmpty ? "-" : f.language)\(f.close == nil ? " (open)" : "")") }
            for (k, v) in view.blockViews.sorted(by: { $0.key < $1.key }) {
                if let d = v as? DiagramView { out.append("\(k) \(Int(d.frame.width))x\(Int(d.frame.height)) \(d.summary)") }
                if let card = v as? LinkCardView, let e = card.embed {
                    out.append("\(k) \(e.provider.title): \(card.title)")
                }
            }
            out.append("players \(view.videoPlayers.count)")
            return out.joined(separator: " | ")
        case "menu":
            return c.slash.map { s in s.items.enumerated().map { ($0.offset == s.highlighted ? ">" : " ") + $0.element.title }.joined(separator: "|") } ?? "closed"
        default:
            return "error unknown blocks command '\(words[1])'"
        }
        return "ok"
    }

    private func player(_ view: MarkdownNSTextView) -> String {
        guard !view.videoPlayers.isEmpty else { return "no video" }
        return view.videoPlayers.enumerated().map { i, pv in
            guard let p = pv.player else { return "player \(i + 1) not loaded" }
            let t = p.currentTime().seconds
            return String(format: "player %d at %.1fs", i + 1, t.isFinite ? t : 0)
        }.joined(separator: ", ")
    }
}
#endif
