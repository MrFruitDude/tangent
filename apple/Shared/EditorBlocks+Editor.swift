import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
import AVKit
#else
import UIKit
#endif

/// What the editor needs from the app for blocks: which issue an editor belongs to, what `@`
/// offers besides people, and the selection toolbar's issue actions. Set once by the app
/// (`AppModel.installEditorBlocks`).
@MainActor
enum EditorBlockHooks {
    /// The issue an editor (by name) belongs to, for sub-issues and inline comments.
    static var issueContext: (String?) -> String? = { _ in nil }
    static var objects: (String) -> [MarkdownBlocks.MentionObject] = { _ in [] }
    static var pastedMention: (String) -> MarkdownBlocks.MentionObject? = { _ in nil }
    /// "Create issue" from the selection (ISS-02).
    static var createIssue: ((MarkdownEditorController) -> Void)?
    /// "Create sub-issues" from the selection, with an optional template id (PROP-31).
    static var createSubIssues: ((MarkdownEditorController, String?) -> Void)?
    /// Issue templates offered for sub-issues of an issue.
    static var templates: (String) -> [(id: String, name: String)] = { _ in [] }
    /// "Comment" on the selection (description editors only).
    static var comment: ((MarkdownEditorController) -> Void)?
    /// `tangent://` links clicked inside an editor.
    static var openLink: ((URL) -> Void)?
    /// What an issue, project or page mention shows now (the live title, `Workspace.mentionDisplay`),
    /// with the issue's status for its icon; nil keeps the stored label.
    static var mentionChip: (MarkdownBlocks.ChipLink, String) -> MentionChipInfo? = { _, _ in nil }
    #if os(macOS)
    /// Shows the shared emoji picker next to a rect of a view.
    static var pickEmoji: ((NSView, NSRect, @escaping (String) -> Void) -> Void)?
    #endif
}

// MARK: - Controller

extension MarkdownEditorController {
    /// Runs a pure block edit against the text and selection; false when it did not apply.
    @discardableResult
    func edit(_ f: (String, NSRange) -> MarkdownEdit?) -> Bool {
        guard let view, let e = f(view.markdown, view.selection) else { return false }
        view.applyEdit(e)
        return true
    }

    func tableEdit(_ op: MarkdownBlocks.TableEdit) -> Bool { edit { MarkdownBlocks.editTable($0, selection: $1, op) } }

    func insertBlock(_ block: MarkdownBlock) {
        edit { MarkdownBlocks.apply(block, $0, caret: $1.location) }
    }

    /// ⌘⇧9: the selected lines become a checklist, or text again.
    func checklistLines() { edit { MarkdownBlocks.toggleChecklistLines($0, selection: $1) } }

    /// ⌘↩ in an editor with nothing to submit (descriptions, pages): ticks the caret's
    /// checklist item (nested items follow), or leaves a code block, table or section.
    func commandReturn() -> Bool {
        guard let view else { return false }
        let caret = view.selection.location
        if let t = MarkdownBlocks.toggleChecklist(view.markdown, at: caret, cascade: true) {
            view.applyEdit(MarkdownEdit(t, view.selection)); return true
        }
        if let e = MarkdownBlocks.exitCodeBlock(view.markdown, caret: caret) ?? MarkdownBlocks.exitTable(view.markdown, caret: caret)
            ?? MarkdownBlocks.exitToggle(view.markdown, caret: caret) { view.applyEdit(e); return true }
        return false
    }

    /// Wraps every selected range (cells picked with ⌘-click included).
    func wrapAll(open: String, close: String) {
        guard let view else { return }
        let ranges = view.selectionRanges
        if ranges.count <= 1 {
            view.applyEdit(MarkdownEditing.toggleWrap(view.markdown, selection: view.selection, open: open, close: close)); return
        }
        let out = MarkdownBlocks.toggleWrap(view.markdown, selections: ranges, open: open, close: close)
        view.applyEdit(MarkdownEdit(out.text, out.selections.first ?? view.selection))
        view.setSelectionRanges(out.selections)
    }

    func highlight() { let h = MarkdownBlocks.highlight; wrapAll(open: h.open, close: h.close) }

    /// Opens or closes the collapsible section whose title line holds `location`. Read-only
    /// text keeps the choice on screen only.
    func toggleSection(at location: Int, index: Int? = nil) -> Bool {
        guard let view else { return false }
        if view.isEditableText {
            guard let t = MarkdownBlocks.setToggle(view.markdown, at: location) else { return false }
            view.applyEdit(MarkdownEdit(t, view.selection))
            commit?()
            return true
        }
        let all = MarkdownBlocks.toggles(in: view.markdown)
        guard let n = index ?? all.firstIndex(where: { location >= $0.head.location && location <= NSMaxRange($0.head) }) else { return false }
        view.styleRef.toggleOverrides[n] = !(view.styleRef.toggleOverrides[n] ?? all[n].isOpen)
        view.restyleText()
        return true
    }

    func styleCallout(color: String? = nil, icon: String? = nil) -> Bool {
        edit { MarkdownBlocks.styleCallout($0, selection: $1, color: color, icon: icon) }
    }

    /// A ⌘-click in a table adds that cell to the selection.
    func pickCell(at location: Int) -> Bool {
        guard let view, let cell = MarkdownBlocks.cellRange(view.markdown, at: location) else { return false }
        // Only picked cells stay picked; a plain text selection gives way.
        let cells = Set(MarkdownBlocks.tables(in: view.markdown).flatMap { $0.cells.flatMap { $0 } }.map { "\($0.location),\($0.length)" })
        var ranges = view.selectionRanges.filter { $0.length > 0 && cells.contains("\($0.location),\($0.length)") }
        if let i = ranges.firstIndex(of: cell) { ranges.remove(at: i) } else { ranges.append(cell) }
        view.setSelectionRanges(ranges.isEmpty ? [NSRange(location: cell.location, length: 0)] : ranges.sorted { $0.location < $1.location })
        return true
    }

    /// Pasted text with a block meaning: a spreadsheet copy becomes a table, an issue key a
    /// mention, a supported address a preview (with a choice to keep it a plain link). Inside
    /// code nothing changes (`MarkdownBlocks.pasteMeaning`). False: paste the text as it is.
    func pasteBlocks(_ s: String) -> Bool {
        guard let view else { return false }
        switch MarkdownBlocks.pasteMeaning(view.markdown, selection: view.selection, pasted: s, mention: EditorBlockHooks.pastedMention) {
        case .literal: return false
        case .table(let e): view.applyEdit(e)
        case .mention(let m): view.applyEdit(MarkdownBlocks.insertMention(view.markdown, range: view.selection, m))
        case .embed(let url):
            let p = MarkdownBlocks.pasteURL(view.markdown, selection: view.selection, url: url)
            view.applyEdit(p.edit)
            slash = SlashMenuState(range: p.range, query: "", items: [.embedChoice(true), .embedChoice(false)],
                                   caret: view.caretRectForMenu, sticky: true)
        }
        return true
    }

    /// The paste choice closed without "Show a preview" (Esc, or the caret moved on): the
    /// address stays a plain link (`MarkdownBlocks.dismissEmbedChoice`). False when
    /// no paste choice is open.
    @discardableResult
    func dismissEmbedChoice() -> Bool {
        guard let s = slash, s.sticky, s.items.contains(.embedChoice(true)), let view else { return false }
        slash = nil
        if let e = MarkdownBlocks.dismissEmbedChoice(view.markdown, range: s.range) {
            // Keep the caret where the person put it, shifted by the added brackets.
            let caret = view.selection.location
            let grown = (e.text as NSString).length - (view.markdown as NSString).length
            view.applyEdit(MarkdownEdit(e.text, NSRange(location: caret >= NSMaxRange(s.range) ? caret + grown : caret, length: 0)))
        }
        return true
    }

    /// Esc on a pop-up menu: the paste choice keeps a plain link; other menus just close.
    func cancelSlash() {
        if !dismissEmbedChoice() { closeSlash() }
    }

    /// The embed-or-link choice stays open until the caret moves away from the address; then it
    /// keeps the plain link.
    func keepsStickyMenu(caret: Int) -> Bool {
        guard let s = slash, s.sticky else { return false }
        if caret == NSMaxRange(s.range) { return true }
        DispatchQueue.main.async { [weak self] in
            guard let self, self.slash?.range == s.range else { return }
            self.dismissEmbedChoice()
        }
        return true
    }

    /// Menu items `@` adds to people: the day a phrase names, then issues, projects and PRs.
    func mentionExtras(_ query: String) -> (dates: [EditorMenuItem], objects: [EditorMenuItem]) {
        (MarkdownBlocks.dates(matching: query).prefix(1).map(EditorMenuItem.date),
         query.isEmpty ? [] : EditorBlockHooks.objects(query).map(EditorMenuItem.object))
    }

    /// Picks the menu items blocks add (dates, objects, the paste choice).
    func pickBlockItem(_ item: EditorMenuItem, range: NSRange) {
        guard let view else { return }
        switch item {
        case .date(let d): view.applyEdit(MarkdownBlocks.insertDate(view.markdown, range: range, date: d))
        case .object(let o): view.applyEdit(MarkdownBlocks.insertMention(view.markdown, range: range, o))
        case .embedChoice(let embed):
            // A preview is drawn from the server's snapshot (`RichEmbedCache`): nothing is
            // fetched from this machine and the Markdown keeps the bare address.
            if !embed { view.applyEdit(MarkdownBlocks.keepAsLink(view.markdown, range: range)) }
        default: break
        }
    }

    // MARK: Selection toolbar

    /// Shows the floating toolbar over a non-empty selection while the editor has focus.
    func selectionChanged() {
        guard let view, view.hasFocus, view.isEditableText, view.selection.length > 0, slash == nil,
              let r = view.selectionRectForToolbar else {
            if toolbar != nil { toolbar = nil }
            return
        }
        if toolbar != r { toolbar = r }
    }

    var issueId: String? { EditorBlockHooks.issueContext(name) }
}

// MARK: - Toolbar

/// The floating toolbar over selected text (EDIT-02): inline styles including highlight, a
/// link, an inline comment (descriptions), and new issues from the selection (ISS-02, PROP-31).
struct SelectionToolbar: View {
    let controller: MarkdownEditorController
    let rect: CGRect

    var body: some View {
        HStack(spacing: 1) {
            tool("bold", "Bold  ⌘B") { controller.wrapAll(open: "**", close: "**") }
            tool("italic", "Italic  ⌘I") { controller.wrapAll(open: "*", close: "*") }
            tool("strikethrough", "Strikethrough  ⇧⌘X") { controller.wrapAll(open: "~~", close: "~~") }
            tool("underline", "Underline  ⌘U") { let u = MarkdownEditing.underline; controller.wrapAll(open: u.open, close: u.close) }
            tool("chevron.left.forwardslash.chevron.right", "Code  ⌘E") { controller.wrapAll(open: "`", close: "`") }
            tool("highlighter", "Highlight  ⇧⌘H") { controller.highlight() }
            tool("link", "Link  ⌘K") { controller.link() }
            divider
            if EditorBlockHooks.comment != nil, controller.name == "description" {
                tool("text.bubble", "Comment on the selection") { EditorBlockHooks.comment?(controller) }
            }
            if EditorBlockHooks.createIssue != nil {
                labelled("plus.square", "New issue", help: "Create an issue from the selected text") { EditorBlockHooks.createIssue?(controller) }
            }
            if let issue = controller.issueId, EditorBlockHooks.createSubIssues != nil {
                let templates = EditorBlockHooks.templates(issue)
                Menu {
                    Button("Without a template") { EditorBlockHooks.createSubIssues?(controller, nil) }
                    if !templates.isEmpty {
                        Divider()
                        ForEach(templates, id: \.id) { t in Button(t.name) { EditorBlockHooks.createSubIssues?(controller, t.id) } }
                    }
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: "list.bullet.indent").font(.system(size: 11.5, weight: .medium))
                        Text("Sub-issues").font(.inter(12, .medium))
                    }
                    .foregroundStyle(Color.cText2).padding(.horizontal, 7).frame(height: 26)
                } primaryAction: {
                    EditorBlockHooks.createSubIssues?(controller, nil)
                }
                .menuStyle(.button).buttonStyle(.plain).fixedSize()
                .help("Turn the selected lines into sub-issues of this issue")
            }
        }
        .padding(3)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.14), radius: 12, y: 4)
        .fixedSize()
    }

    private var divider: some View { Rectangle().fill(Color.cBorder).frame(width: 1, height: 16).padding(.horizontal, 3) }

    private func tool(_ symbol: String, _ help: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol).font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText2)
                .frame(width: 26, height: 26).contentShape(Rectangle())
        }
        .buttonStyle(HoverRowStyle()).help(help).accessibilityLabel(help)
    }

    private func labelled(_ symbol: String, _ title: String, help: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 4) {
                Image(systemName: symbol).font(.system(size: 11.5, weight: .medium))
                Text(title).font(.inter(12, .medium))
            }
            .foregroundStyle(Color.cText2).padding(.horizontal, 7).frame(height: 26).contentShape(Rectangle())
        }
        .buttonStyle(HoverRowStyle()).help(help)
    }
}

/// Places the toolbar above the selection (below it on the first line).
struct SelectionToolbarOverlay: View {
    let controller: MarkdownEditorController

    var body: some View {
        if let r = controller.toolbar {
            SelectionToolbar(controller: controller, rect: r)
                .offset(x: max(0, r.minX - 6), y: r.minY >= 40 ? r.minY - 38 : r.maxY + 6)
                .transition(.opacity)
        }
    }
}

/// A row of the pop-up menu for the items blocks add.
struct BlockMenuRow: View {
    let item: EditorMenuItem

    var body: some View {
        HStack(spacing: 9) {
            switch item {
            case .date(let d):
                Image(systemName: "calendar").font(.system(size: 12)).foregroundStyle(Color.cText2).frame(width: 18)
                Text(MarkdownBlocks.dateLink(d).dropFirst().prefix { $0 != "]" }).font(.inter(13)).foregroundStyle(Color.cText)
                Spacer(minLength: 8)
                Text("Date").font(.inter(11.5)).foregroundStyle(Color.cText3)
            case .object(let o):
                Image(systemName: o.kind == .issue ? "circle.dashed" : o.kind == .project ? "cube" : "arrow.triangle.pull")
                    .font(.system(size: 12)).foregroundStyle(Color.cText2).frame(width: 18)
                Text(o.label).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                Spacer(minLength: 8)
                Text(o.detail).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1)
            case .embedChoice(let embed):
                Image(systemName: embed ? "rectangle.on.rectangle" : "link").font(.system(size: 12)).foregroundStyle(Color.cText2).frame(width: 18)
                Text(embed ? "Show a preview" : "Keep as a plain link").font(.inter(13)).foregroundStyle(Color.cText)
                Spacer(minLength: 8)
                Text(embed ? "Preview" : "Esc").font(.inter(11.5)).foregroundStyle(Color.cText3)
            default:
                Text(item.title).font(.inter(13)).foregroundStyle(Color.cText)
            }
        }
    }
}

// MARK: - Text views

#if os(macOS)
extension MarkdownNSTextView {
    var isEditableText: Bool { isEditable }
    var styleRef: MarkdownStyler.Style {
        get { style }
        set { style = newValue }
    }
    func restyleText() { restyle() }

    var selectionRanges: [NSRange] { selectedRanges.map(\.rangeValue) }
    func setSelectionRanges(_ r: [NSRange]) {
        guard !r.isEmpty else { return }
        setSelectedRanges(r.map { NSValue(range: $0) }, affinity: .downstream, stillSelecting: false)
    }

    var caretRectForMenu: CGRect { caretRect() }

    /// The editor's live chips (mentions drawn with their current title).
    var liveChipRanges: [NSRange] {
        let text = string
        return MarkdownBlocks.mentionChips(in: text).filter { EditorBlockHooks.mentionChip($0, text) != nil }.map(\.range)
    }

    /// Delete beside a live chip removes the whole chip (`MarkdownBlocks.chipDeletion`).
    func deleteWholeChip(backward: Bool) -> Bool {
        let sel = selectedRange()
        guard isEditable, sel.length == 0, let r = MarkdownBlocks.chipDeletion(at: sel.location, chips: liveChipRanges, backward: backward) else { return false }
        applyEdit(MarkdownEdit((string as NSString).replacingCharacters(in: r, with: ""), NSRange(location: r.location, length: 0)))
        return true
    }

    /// Where a selection may go near live mention chips: their stored label is hidden, so the
    /// caret steps over a chip (arrow keys) or lands on its nearer edge (a click or jump), and a
    /// selection that ends inside one takes the whole chip (`MarkdownBlocks.snapCaret`).
    func selectionToChange(_ new: NSRange, from old: NSRange?) -> NSRange {
        let chips = liveChipRanges
        guard !chips.isEmpty else { return new }
        if new.length == 0 {
            // A one-character step is an arrow key: it crosses the chip in its direction.
            let from = old.flatMap { $0.length == 0 && abs($0.location - new.location) == 1 ? $0.location : nil }
            return NSRange(location: MarkdownBlocks.snapCaret(new.location, chips: chips, from: from), length: 0)
        }
        let start = chips.first { new.location > $0.location && new.location < NSMaxRange($0) }?.location ?? new.location
        let end = chips.first { NSMaxRange(new) > $0.location && NSMaxRange(new) < NSMaxRange($0) }.map(NSMaxRange) ?? NSMaxRange(new)
        return NSRange(location: start, length: end - start)
    }

    /// The selection's box in view coordinates.
    var selectionRectForToolbar: CGRect? {
        guard let lm = layoutManager, let tc = textContainer else { return nil }
        let sel = selectedRange()
        guard sel.length > 0, NSMaxRange(sel) <= (string as NSString).length else { return nil }
        let g = lm.glyphRange(forCharacterRange: sel, actualCharacterRange: nil)
        var first = CGRect.null
        lm.enumerateEnclosingRects(forGlyphRange: g, withinSelectedGlyphRange: g, in: tc) { r, stop in first = r; stop.pointee = true }
        guard !first.isNull else { return nil }
        return first.offsetBy(dx: textContainerOrigin.x, dy: textContainerOrigin.y)
    }

    /// Editor shortcuts for blocks. True when handled.
    func blockKey(_ event: NSEvent) -> Bool {
        guard let controller, isEditable else { return false }
        let mods = event.modifierFlags.intersection([.command, .shift, .option, .control])
        let key = event.charactersIgnoringModifiers?.lowercased() ?? ""
        switch (mods, key) {
        case ([.command, .shift], "9"), ([.command, .shift], "("): controller.checklistLines(); return true
        case ([.command, .shift], "h"): controller.highlight(); return true
        case ([.command], "\r"):
            // ⌘↩ posts wherever there is something to post; block meanings only elsewhere (EditorKeys).
            switch EditorKeys.returnAction(command: true, shift: false, menuOpen: controller.slash != nil, isComment: isComment,
                                           submitOnEnter: AccountRuntime.submitOnEnter, canSubmit: onSubmit != nil) {
            case .submit: onSubmit?(); return true
            default: return controller.commandReturn()
            }
        default: break
        }
        // ⌘B and friends apply to every picked cell.
        if selectedRanges.count > 1 {
            let wraps: [String: (String, String)] = ["b": ("**", "**"), "i": ("*", "*"), "e": ("`", "`"), "u": (MarkdownEditing.underline.open, MarkdownEditing.underline.close)]
            if mods == [.command], let w = wraps[key] { controller.wrapAll(open: w.0, close: w.1); return true }
            if mods == [.command, .shift], key == "x" { controller.wrapAll(open: "~~", close: "~~"); return true }
        }
        return false
    }

    /// Clicks with a block meaning: a section's chevron, ⌘-click on a table cell.
    func blockMouseDown(_ event: NSEvent) -> Bool {
        guard let controller else { return false }
        let p = convert(event.locationInWindow, from: nil)
        if let hit = BlockDecor.toggle(at: p, in: self) {
            return controller.toggleSection(at: hit.toggle.head.location, index: hit.index)
        }
        if event.modifierFlags.contains(.command), isEditable {
            let i = characterIndexForInsertion(at: p)
            if controller.pickCell(at: i) { return true }
        }
        return false
    }

    /// Time codes and `#t=` links seek the video above them; other `tangent://` links go to the app.
    func blockLink(_ link: Any, at index: Int) -> Bool {
        guard let url = (link as? URL) ?? (link as? String).flatMap(URL.init(string:)) else { return false }
        if url.scheme == "tangent", url.host == "seek", let s = Int(url.lastPathComponent) { seek(to: s, near: index); return true }
        let plain = MarkdownBlocks.withoutTime(url.absoluteString)
        if let t = MarkdownBlocks.startTime(of: url.absoluteString), MediaEmbed.find(in: string).contains(where: { MarkdownBlocks.withoutTime($0.url) == plain }) {
            seek(to: t, near: index, url: plain); return true
        }
        if url.scheme == "tangent", let open = EditorBlockHooks.openLink { open(url); return true }
        return false
    }

    var videoPlayers: [AVPlayerView] { subviews.compactMap { $0 as? AVPlayerView }.sorted { $0.frame.minY < $1.frame.minY } }

    /// Seeks the video nearest above `index` (or the one playing `url`). Returns where it is.
    @discardableResult
    func seek(to seconds: Int, near index: Int?, url: String? = nil) -> String {
        var players = videoPlayers
        if let url {
            let embeds = MediaEmbed.find(in: string).filter { $0.kind == .video }
            if let k = embeds.firstIndex(where: { MarkdownBlocks.withoutTime($0.url) == url }), players.indices.contains(k) { players = [players[k]] }
        } else if let index, let lm = layoutManager, (string as NSString).length > 0 {
            let g = lm.glyphIndexForCharacter(at: min((string as NSString).length - 1, index))
            let y = lm.lineFragmentRect(forGlyphAt: g, effectiveRange: nil).minY + textContainerOrigin.y
            if let above = players.last(where: { $0.frame.minY <= y }) { players = [above] }
        }
        guard let pv = players.first else { return "no video" }
        guard let player = pv.player else { return "video not loaded" }
        player.seek(to: CMTime(seconds: Double(seconds), preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero)
        return "seeked \(seconds)"
    }

    /// The Markdown link that starts the first video at its current time.
    func videoTimeLink() -> String? {
        guard let e = MediaEmbed.find(in: string).first(where: { $0.kind == .video }), let pv = videoPlayers.first else { return nil }
        let t = pv.player.map { Int($0.currentTime().seconds.isFinite ? $0.currentTime().seconds : 0) } ?? 0
        return MarkdownBlocks.timeLink(url: e.url, seconds: t)
    }

    /// Table, callout, preview and video actions on top of the text view's own menu.
    func blockMenu(_ base: NSMenu?, _ event: NSEvent) -> NSMenu? {
        guard let controller else { return base }
        let menu = base ?? NSMenu()
        var items: [NSMenuItem] = []
        let i = characterIndexForInsertion(at: convert(event.locationInWindow, from: nil))
        let text = string
        if isEditable, let (_, _, col) = MarkdownBlocks.table(in: text, at: i) {
            let sub = NSMenu()
            let ops: [(String, MarkdownBlocks.TableEdit)] = [("Insert row above", .rowAbove), ("Insert row below", .rowBelow),
                                                            ("Insert column left", .columnLeft), ("Insert column right", .columnRight),
                                                            ("Delete row", .deleteRow), ("Delete column", .deleteColumn),
                                                            ("Sort A → Z by this column", .sort(column: col, ascending: true)),
                                                            ("Sort Z → A by this column", .sort(column: col, ascending: false))]
            for (title, op) in ops {
                sub.addItem(BlockMenuItem(title) { [weak self] in self?.setSelectedRange(NSRange(location: i, length: 0)); _ = controller.tableEdit(op) })
            }
            let item = NSMenuItem(title: "Table", action: nil, keyEquivalent: "")
            item.submenu = sub
            items.append(item)
        }
        if isEditable, MarkdownBlocks.callouts(in: text).contains(where: { i >= $0.range.location && i <= NSMaxRange($0.range) }) {
            let sub = NSMenu()
            for c in MarkdownBlocks.calloutColors {
                sub.addItem(BlockMenuItem(c.capitalized) { [weak self] in self?.setSelectedRange(NSRange(location: i, length: 0)); _ = controller.styleCallout(color: c) })
            }
            let colours = NSMenuItem(title: "Callout colour", action: nil, keyEquivalent: "")
            colours.submenu = sub
            items.append(colours)
            items.append(BlockMenuItem("Callout icon…") { [weak self] in
                guard let self else { return }
                self.setSelectedRange(NSRange(location: i, length: 0))
                let r = self.caretRect()
                EditorBlockHooks.pickEmoji?(self, r) { emoji in _ = controller.styleCallout(icon: emoji) }
            })
        }
        if isEditable {
            let line = (text as NSString).lineRange(for: NSRange(location: min(i, (text as NSString).length), length: 0))
            if let e = MarkdownBlocks.linkEmbeds(in: text).first(where: { NSLocationInRange($0.line.location, line) }) {
                items.append(BlockMenuItem("Show as a plain link") { [weak self] in
                    guard let self else { return }
                    self.applyEdit(MarkdownBlocks.keepAsLink(self.string, range: NSRange(location: e.line.location, length: e.line.length)))
                })
            } else if let e = MarkdownBlocks.makeEmbed(text, at: i) {
                items.append(BlockMenuItem("Show a preview") { [weak self] in
                    guard let self else { return }
                    // The preview comes from the server's snapshot; nothing is fetched here.
                    self.applyEdit(e)
                })
            }
        }
        if let link = videoTimeLink() {
            items.append(BlockMenuItem("Copy link to the video at this moment") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(link, forType: .string)
            })
        }
        guard !items.isEmpty else { return menu }
        for (n, item) in items.enumerated() { menu.insertItem(item, at: n) }
        menu.insertItem(.separator(), at: items.count)
        return menu
    }
}

/// A menu item that runs a closure.
final class BlockMenuItem: NSMenuItem {
    private let run: () -> Void
    init(_ title: String, _ run: @escaping () -> Void) {
        self.run = run
        super.init(title: title, action: #selector(fire), keyEquivalent: "")
        target = self
    }
    required init(coder: NSCoder) { fatalError() }
    @objc private func fire() { run() }
}
#else
extension MarkdownUITextView {
    var isEditableText: Bool { isEditable }
    var styleRef: MarkdownStyler.Style {
        get { style }
        set { style = newValue }
    }
    func restyleText() { restyle() }
    var selectionRanges: [NSRange] { [selectedRange] }
    func setSelectionRanges(_ r: [NSRange]) { if let f = r.first { selectedRange = f } }
    var caretRectForMenu: CGRect { caret() }

    var selectionRectForToolbar: CGRect? {
        guard let r = selectedTextRange, !r.isEmpty else { return nil }
        let rect = firstRect(for: r)
        return rect.isNull ? nil : rect
    }
}
#endif
