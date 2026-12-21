import SwiftUI
import Observation
import UniformTypeIdentifiers
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// One row of the editor's pop-up menu: a block (after `/`), a person or a page (after `@`) or an
/// emoji (after `:`, `EmojiShortcodes`).
enum EditorMenuItem: Hashable {
    case block(MarkdownBlock)
    case person(User)
    case page(TangentKit.Document)
    case emoji(EmojiChoice)
    // Editor blocks (EditorBlocks+Editor.swift): a day after `@`, an issue, project or pull
    // request after `@`, and the preview-or-link choice after pasting an address.
    case date(Date)
    case object(MarkdownBlocks.MentionObject)
    case embedChoice(Bool)
    /// After `[[`: a new page with the typed title, linked in place (EDIT-23, TeamHome.swift).
    case newPage(String)

    var title: String {
        switch self {
        case .block(let b): b.title
        case .person(let u): u.name
        case .page(let d): d.title
        case .emoji(let e): ":\(e.name):"
        case .date(let d): String(MarkdownBlocks.dateLink(d).dropFirst().prefix { $0 != "]" })
        case .object(let o): o.label
        case .embedChoice(let embed): embed ? "Show a preview" : "Keep as a plain link"
        case .newPage(let t): "New page “\(t)”"
        }
    }
}

/// The open pop-up menu: what was typed after `/` or `@`, the matching items and where the caret is.
struct SlashMenuState: Equatable {
    var range: NSRange
    var query: String
    var items: [EditorMenuItem]
    var highlighted = 0
    var caret: CGRect
    /// Stays open while the caret sits after `range` (the paste choice).
    var sticky = false
}

/// Shared between the SwiftUI wrapper and the native text view: slash-menu state and the
/// commands that edit text, so menu clicks, keys and automation all run the same code.
@MainActor
@Observable
final class MarkdownEditorController {
    var slash: SlashMenuState?
    /// Where the selection toolbar sits (the selection's first line), nil when hidden.
    var toolbar: CGRect?
    /// The name this editor is registered under, if any.
    @ObservationIgnored var name: String?
    /// Bumped when embedded media finishes loading, so SwiftUI measures the editor again.
    var mediaVersion = 0
    @ObservationIgnored weak var view: MarkdownNativeTextView?
    /// Saves the text when an upload finishes after the editor lost focus.
    @ObservationIgnored var commit: (() -> Void)?

    /// The text view currently being edited, if any (for the key monitor and automation).
    @ObservationIgnored nonisolated(unsafe) static weak var active: MarkdownEditorController?
    /// Named editors on screen ("description", "comment", "new-description", one
    /// `EditorNames.reply` per open thread): what the paperclip and emoji buttons beside an
    /// editor act on, and what automation reaches.
    static let registry = EditorRegistry<MarkdownEditorController>()

    /// Uploads a file and returns where it lives. Set once by the app; nil when offline.
    @ObservationIgnored nonisolated(unsafe) static var uploader: (@MainActor (Data, String, String) async throws -> UploadedFile)?

    /// Who `@` can mention. Set once by the app from the workspace's members.
    @ObservationIgnored nonisolated(unsafe) static var people: @MainActor () -> [User] = { [] }

    /// Pages `@` can reference (DOC-14). Set once by the app.
    @ObservationIgnored nonisolated(unsafe) static var pages: @MainActor () -> [TangentKit.Document] = { [] }
    /// Makes a page for `[[title` (EDIT-23) and returns its id. Set once by the app.
    @ObservationIgnored nonisolated(unsafe) static var createPage: @MainActor (String) -> String? = { _ in nil }

    /// Emoji `:shortcode:` completion offers (the workspace's own first). Set once by the app.
    @ObservationIgnored nonisolated(unsafe) static var emoji: @MainActor (String) -> [EmojiChoice] = { q in
        EmojiCatalog.search(q).map { EmojiChoice(value: $0.emoji, name: $0.names[0], imageURL: nil) }
    }
    /// Opens a file chooser for this editor (⌘⇧A, the attach button). Set by the app.
    @ObservationIgnored nonisolated(unsafe) static var chooseFiles: (@MainActor (MarkdownEditorController) -> Void)?

    /// The selection, for actions on selected text (a comment on part of a description).
    var selection = NSRange(location: 0, length: 0)
    /// Spans shaded as inline-comment anchors, and what a click on one does (its index).
    @ObservationIgnored var highlights: [NSRange] = []
    @ObservationIgnored var onHighlightClick: ((Int) -> Void)?
    /// Background tints drawn under the text (a page's authorship overlay, DocumentCollabViews.swift),
    /// and what "Copy link to heading" in the context menu does (DOC-15).
    @ObservationIgnored var tints: [(range: NSRange, color: PlatformColor)] = []
    @ObservationIgnored var headingLink: ((DocumentHeading) -> Void)?

    static func named(_ name: String) -> MarkdownEditorController? { registry.editor(name) }

    var text: String { view?.markdown ?? "" }

    /// Gives this editor keyboard focus inside its own window (never activates the app).
    func focus() {
        #if os(macOS)
        if let view { view.window?.makeFirstResponder(view) }
        #else
        view?.becomeFirstResponder()
        #endif
    }

    func blur() {
        #if os(macOS)
        if let view, view.window?.firstResponder === view { view.window?.makeFirstResponder(nil) }
        #else
        view?.resignFirstResponder()
        #endif
    }

    func pick(_ item: EditorMenuItem) {
        guard let s = slash, let view else { return }
        switch item {
        case .block(let block): view.applyEdit(MarkdownEditing.apply(block, view.markdown, slash: s.range))
        case .person(let u): view.applyEdit(MarkdownEditing.mention(view.markdown, range: s.range, userId: u.id, name: u.name))
        case .page(let d): view.applyEdit(MarkdownEditing.pageReference(view.markdown, range: s.range, documentId: d.id, title: d.title))
        case .newPage(let title):
            if let id = Self.createPage(title) { view.applyEdit(MarkdownEditing.pageReference(view.markdown, range: s.range, documentId: id, title: title)) }
        case .emoji(let e):
            let done = EmojiShortcodes.insert(e.value, in: view.markdown, range: s.range)
            view.applyEdit(MarkdownEdit(done.text, NSRange(location: done.caret, length: 0)))
        default: pickBlockItem(item, range: s.range)
        }
        slash = nil
    }

    func pickHighlighted() {
        guard let s = slash, s.items.indices.contains(s.highlighted) else { return }
        pick(s.items[s.highlighted])
    }

    func moveHighlight(_ delta: Int) {
        guard var s = slash, !s.items.isEmpty else { return }
        s.highlighted = (s.highlighted + delta + s.items.count) % s.items.count
        slash = s
    }

    func closeSlash() { slash = nil }

    func wrap(_ marker: String) {
        guard let view else { return }
        view.applyEdit(MarkdownEditing.toggleWrap(view.markdown, selection: view.selection, marker: marker))
    }

    /// Format bar: turns the caret's line into a block, or back to text.
    func toggleLine(_ block: MarkdownBlock) {
        guard let view else { return }
        view.applyEdit(MarkdownEditing.toggleLine(block, view.markdown, selection: view.selection))
    }

    /// Photos picked while the editor isn't focused go after the existing text.
    func attachAtCaretOrEnd(_ data: Data, filename: String) {
        guard let view else { return }
        if !view.hasFocus { view.setSelection(NSRange(location: (view.markdown as NSString).length, length: 0)) }
        attach(data, filename: filename)
    }

    func underline() {
        guard let view else { return }
        let u = MarkdownEditing.underline
        view.applyEdit(MarkdownEditing.toggleWrap(view.markdown, selection: view.selection, open: u.open, close: u.close))
    }

    func link(url: String? = nil) {
        guard let view else { return }
        view.applyEdit(MarkdownEditing.link(view.markdown, selection: view.selection, url: url))
    }

    /// Replays typing: inserts text at the selection as if typed, then runs the same
    /// post-edit checks (slash menu). Used by automation, which never synthesises key events.
    func type(_ text: String) {
        guard let view else { return }
        for ch in text {
            if ch == "\n" {
                // The same decision as the keyboard's Return (EditorKeys, PREF-05).
                let tv = view as? MarkdownNativeTextView
                switch EditorKeys.returnAction(command: false, shift: false, menuOpen: slash != nil, isComment: tv?.isComment ?? false,
                                               submitOnEnter: AccountRuntime.submitOnEnter, canSubmit: tv?.onSubmit != nil) {
                case .pickMenuItem: pickHighlighted(); continue
                case .submit: tv?.onSubmit?(); continue
                case .blockCommand, .newline:
                    if let e = MarkdownEditing.newline(view.markdown, caret: view.selection.location) { view.applyEdit(e); continue }
                }
            }
            let ns = view.markdown as NSString
            let sel = view.selection
            let s = String(ch)
            view.applyEdit(MarkdownEdit(ns.replacingCharacters(in: sel, with: s), NSRange(location: sel.location + (s as NSString).length, length: 0)))
        }
    }

    /// Uploads a file and embeds it at the caret, on a line of its own: images, video and
    /// audio show inline, anything else becomes a link. A placeholder holds the place meanwhile.
    func attach(_ data: Data, filename: String) {
        guard let view, let uploader = Self.uploader else { return }
        let type = UTType(filenameExtension: (filename as NSString).pathExtension)?.preferredMIMEType ?? "application/octet-stream"
        let placeholder = "![Uploading \(filename.replacingOccurrences(of: "]", with: ")"))…]()"
        let ns = view.markdown as NSString
        let sel = view.selection
        let atLineStart = sel.location == 0 || ns.character(at: sel.location - 1) == 0x0A
        let insert = (atLineStart ? "" : "\n") + placeholder + "\n"
        view.applyEdit(MarkdownEdit(ns.replacingCharacters(in: sel, with: insert),
                                    NSRange(location: sel.location + (insert as NSString).length, length: 0)))
        Task { @MainActor [weak self] in
            let file = try? await uploader(data, filename, type)
            guard let self, let view = self.view else { return }
            let text = view.markdown as NSString
            var range = text.range(of: placeholder)
            guard range.location != NSNotFound else { return }
            let replacement = file?.markdown ?? ""
            if file == nil, NSMaxRange(range) < text.length, text.character(at: NSMaxRange(range)) == 0x0A { range.length += 1 }
            var caret = view.selection
            if caret.location >= NSMaxRange(range) { caret.location += (replacement as NSString).length - range.length }
            view.applyEdit(MarkdownEdit(text.replacingCharacters(in: range, with: replacement), caret))
            if !view.hasFocus { self.commit?() }
        }
    }

    /// Selects a range of the text (automation).
    func select(_ range: NSRange) {
        guard let view else { return }
        let n = (view.markdown as NSString).length
        let loc = min(max(0, range.location), n)
        view.setSelection(NSRange(location: loc, length: min(max(0, range.length), n - loc)))
    }

    /// Inserts an emoji at the caret (the composer's emoji button).
    func insertEmoji(_ value: String) {
        guard let view else { return }
        let sel = view.selection
        let done = EmojiShortcodes.insert(value, in: view.markdown, range: sel)
        view.applyEdit(MarkdownEdit(done.text, NSRange(location: done.caret, length: 0)))
    }

    func updateSlash(text: String, caret: Int, caretRect: CGRect) {
        if keepsStickyMenu(caret: caret) { return }
        // A typed `:name:` of a known emoji becomes the emoji, once the text view has finished
        // its own edit (changing the text inside its change notification would fight it).
        if EmojiShortcodes.completed(text, caret: caret) != nil {
            slash = nil
            DispatchQueue.main.async { [weak self] in
                guard let view = self?.view, let done = EmojiShortcodes.completed(view.markdown, caret: view.selection.location) else { return }
                let replaced = (view.markdown as NSString).replacingCharacters(in: done.range, with: done.emoji)
                view.applyEdit(MarkdownEdit(replaced, NSRange(location: done.range.location + (done.emoji as NSString).length, length: 0)))
            }
            return
        }
        let items: [EditorMenuItem]
        let q: (range: NSRange, query: String)
        if let e = EmojiShortcodes.query(text, caret: caret) {
            q = e
            items = Self.emoji(e.query).prefix(8).map(EditorMenuItem.emoji)
        } else if let p = MarkdownEditing.pageLinkQuery(text, caret: caret) {
            // `[[`: pages to link, then a new page with the typed title (EDIT-23).
            q = p
            let title = p.query.trimmingCharacters(in: .whitespaces)
            let found = MarkdownEditing.pages(Self.pages(), matching: title, limit: 8)
            let exact = found.contains { $0.title.caseInsensitiveCompare(title) == .orderedSame }
            items = found.map(EditorMenuItem.page) + (title.isEmpty || exact ? [] : [.newPage(title)])
        } else if let m = MarkdownEditing.mentionQuery(text, caret: caret) {
            q = m
            // Dates, people, then pages (DOC-14), then issues, projects and pull requests.
            let extras = mentionExtras(m.query)
            items = Array((extras.dates
                + MarkdownEditing.people(Self.people(), matching: m.query, limit: 6).map(EditorMenuItem.person)
                + MarkdownEditing.pages(Self.pages(), matching: m.query, limit: m.query.isEmpty ? 3 : 5).map(EditorMenuItem.page)
                + extras.objects).prefix(14))
        } else if let sl = MarkdownEditing.slashQuery(text, caret: caret) {
            q = sl
            items = MarkdownEditing.blocks(matching: sl.query).map(EditorMenuItem.block)
        } else { slash = nil; return }
        guard !items.isEmpty else { slash = nil; return }
        let keep = slash.map { min($0.highlighted, items.count - 1) } ?? 0
        slash = SlashMenuState(range: q.range, query: q.query, items: items, highlighted: q.query == slash?.query ? keep : 0, caret: caretRect)
    }
}

/// A Markdown text editor that grows with its content. Typing Markdown formats it in place;
/// `/` opens a block menu; ⌘B ⌘I ⌘E ⌘⇧X wrap the selection; ⌘K or pasting a URL over a
/// selection makes a link; Return continues lists and Tab indents them.
struct MarkdownEditor: View {
    @Binding var text: String
    var placeholder: String
    var size: CGFloat = 14.5
    var editable = true
    var onBeginEditing: () -> Void = {}
    var onEndEditing: () -> Void = {}
    var onSubmit: (() -> Void)? = nil
    /// A name for automation (`editor <name> …` in tangentctl).
    var name: String? = nil
    var allowsInlineAgent = true
    /// Shade `{{placeholder}}` prompts (template bodies and the composer only).
    var prompts = false
    /// Spans shaded as inline-comment anchors; a click on one calls `onHighlightClick` with its index.
    var highlights: [NSRange] = []
    var onHighlightClick: ((Int) -> Void)? = nil
    @State private var controller = MarkdownEditorController()

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            editor
            // `@Tangent …` in a comment or description: the agent's answer goes in its place (AgentChat.swift, AI-05).
            if editable, allowsInlineAgent, !(name ?? "").hasPrefix("template"), let m = AgentRules.mention(in: text) {
                AgentMentionBar(controller: controller, request: m.request)
            }
        }
    }

    private var editor: some View {
        NativeMarkdownView(text: $text, size: size, editable: editable, controller: controller,
                           onBegin: onBeginEditing, onEnd: onEndEditing, onSubmit: onSubmit, mediaVersion: controller.mediaVersion,
                           prompts: prompts, isComment: AccountRuntime.isCommentEditor(name: name, placeholder: placeholder))
            .overlay(alignment: .topLeading) {
                if text.isEmpty && editable {
                    Text(placeholder).font(.inter(size)).foregroundStyle(Color.cText3).allowsHitTesting(false)
                        .padding(.leading, NativeMarkdownView.inset.width)
                }
            }
            .overlay(alignment: .topLeading) {
                if let slash = controller.slash {
                    SlashMenu(state: slash) { controller.pick($0) }
                        .offset(x: max(0, slash.caret.minX - 8), y: slash.caret.maxY + 6)
                        .zIndex(10)
                }
            }
            .overlay(alignment: .topLeading) { SelectionToolbarOverlay(controller: controller).zIndex(11) }
            .zIndex(controller.slash == nil && controller.toolbar == nil ? 0 : 10)
            .onAppear { controller.commit = onEndEditing; controller.name = name }
            .onAppear { controller.onHighlightClick = onHighlightClick; controller.setHighlights(highlights) }
            .onChange(of: highlights) { _, now in controller.onHighlightClick = onHighlightClick; controller.setHighlights(now) }
            .onAppear { if let name { MarkdownEditorController.registry.register(controller, as: name) } }
            .onDisappear { if let name { MarkdownEditorController.registry.unregister(controller, as: name) } }
    }
}

struct SlashMenu: View {
    let state: SlashMenuState
    let pick: (EditorMenuItem) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            ForEach(Array(state.items.enumerated()), id: \.element) { i, item in
                Button { pick(item) } label: {
                    HStack(spacing: 10) {
                        switch item {
                        case .block(let block):
                            Text(block.title).font(.inter(13)).foregroundStyle(Color.cText)
                            Spacer(minLength: 16)
                            Text(block.hint).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText3)
                        case .person(let user):
                            Avatar(user: user, size: 18)
                            Text(user.name).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                            Spacer(minLength: 0)
                        case .page(let doc):
                            DocumentGlyph(document: doc, size: 14).frame(width: 18)
                            Text(doc.title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                            Spacer(minLength: 0)
                        case .newPage(let t):
                            Glyph(name: "plus", size: 14).foregroundStyle(Color.cText2).frame(width: 18)
                            Text("New page “\(t)”").font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                            Spacer(minLength: 0)
                        case .emoji(let e):
                            EmojiGlyph(value: e.value, size: 16)
                            Text(":\(e.name):").font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                            Spacer(minLength: 0)
                        default:
                            BlockMenuRow(item: item)
                        }
                    }
                    .padding(.horizontal, 10).frame(height: 30)
                    .background(RoundedRectangle(cornerRadius: 6).fill(i == state.highlighted ? Color.cSelected : .clear))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(4)
        .frame(width: state.items.contains { if case .object = $0 { true } else { false } } ? 340 : state.items.contains { if case .block = $0 { true } else { false } } ? 280 : 230)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.14), radius: 16, y: 6)
    }
}

// MARK: - Native text views

/// What both platforms' text views provide to the controller.
@MainActor
protocol MarkdownTextHost: AnyObject {
    var markdown: String { get }
    var selection: NSRange { get }
    var hasFocus: Bool { get }
    func applyEdit(_ e: MarkdownEdit)
    func setSelection(_ r: NSRange)
}

#if os(macOS)

typealias MarkdownNativeTextView = MarkdownNSTextView

final class MarkdownNSTextView: NSTextView, MarkdownTextHost {
    var controller: MarkdownEditorController?
    var style = MarkdownStyler.Style()
    var onSubmit: (() -> Void)?
    /// A comment box: Return may post it (PREF-05, `AccountRuntime.submitOnEnter`).
    var isComment = false
    /// What the pending change inserts, nil for undo and redo (emoticons, PREF-04).
    var lastTyped: String?
    /// How far my undo steps reach, so a co-editor's change can't corrupt ⌘Z (DOC-07).
    var undoGuard = CoEditUndoGuard()
    /// A co-editor's change is being put in (not mine, not through undo).
    var applyingIncoming = false

    var markdown: String { string }
    var selection: NSRange { selectedRange() }
    var hasFocus: Bool { window?.firstResponder === self }
    private var embedViews: [String: NSView] = [:]
    private var emojiViews: [String: InlineEmojiView] = [:]
    /// Diagram and link-preview views (EditorBlocks.swift).
    var blockViews: [String: NSView] = [:]
    nonisolated(unsafe) private var mediaObserver: NSObjectProtocol?

    func setSelection(_ r: NSRange) { setSelectedRange(r) }

    /// Table grids, callout boxes and section chevrons go under the text.
    override func draw(_ dirtyRect: NSRect) {
        BlockDecor.draw(in: self)
        super.draw(dirtyRect)
    }

    override func menu(for event: NSEvent) -> NSMenu? { headingMenu(blockMenu(super.menu(for: event), event), event) }

    /// Replaces only the span that changed, through the text system so undo works.
    func applyEdit(_ e: MarkdownEdit) {
        let old = string as NSString, new = e.text as NSString
        var start = 0
        while start < old.length, start < new.length, old.character(at: start) == new.character(at: start) { start += 1 }
        var oldEnd = old.length, newEnd = new.length
        while oldEnd > start, newEnd > start, old.character(at: oldEnd - 1) == new.character(at: newEnd - 1) { oldEnd -= 1; newEnd -= 1 }
        let range = NSRange(location: start, length: oldEnd - start)
        let replacement = new.substring(with: NSRange(location: start, length: newEnd - start))
        if range.length > 0 || !replacement.isEmpty, shouldChangeText(in: range, replacementString: replacement) {
            textStorage?.replaceCharacters(in: range, with: replacement)
            didChangeText()
        }
        setSelectedRange(e.selection)
    }

    func restyle() {
        guard let storage = textStorage else { return }
        style.editingSelection = hasFocus && isEditable ? selectedRange() : nil
        style.revealing = revealedNow()
        mermaidHidden = style.hiddenMermaid(in: string)
        MarkdownStyler.apply(to: storage, style: style)
        controller?.shadeTints(storage)
        controller?.shadeHighlights(storage)
        typingAttributes = [.font: Typeface.platform(style.size), .foregroundColor: style.text]
        layoutEmbeds()
        needsDisplay = true
    }

    /// Positions the image and player views below their embed lines. Returns the lowest edge.
    @discardableResult
    func layoutEmbeds() -> CGFloat {
        guard let lm = layoutManager, let tc = textContainer else { return 0 }
        let placements = EmbedLayout.placements(text: string, layoutManager: lm, container: tc, origin: textContainerOrigin)
        var live = Set<String>(), bottom: CGFloat = 0
        for p in placements {
            live.insert(p.key)
            let view = embedViews[p.key] ?? EmbedViews.make(p.embed)
            embedViews[p.key] = view
            if view.superview !== self { addSubview(view) }
            view.frame = p.frame
            EmbedViews.update(view, p.embed)
            bottom = max(bottom, p.frame.maxY)
        }
        for (key, view) in embedViews where !live.contains(key) { view.removeFromSuperview(); embedViews[key] = nil }
        layoutInlineEmoji()
        bottom = max(bottom, BlockEmbeds.layout(in: self, views: &blockViews))
        return bottom
    }

    /// Puts each workspace emoji's image over the gap the styler left for it.
    func layoutInlineEmoji() {
        InlineEmoji.layout(in: self, storage: textStorage, layoutManager: layoutManager, container: textContainer,
                           origin: textContainerOrigin, size: style.size, views: &emojiViews)
    }

    nonisolated(unsafe) private var replicaObserver: NSObjectProtocol?
    /// The ```mermaid blocks whose source was hidden when last styled.
    private(set) var mermaidHidden: Set<Int> = []

    /// The lines whose syntax shows: where the caret is, while this editor has focus.
    private func revealedNow() -> NSRange? {
        MarkdownBlocks.revealedRange(in: string, selection: selectedRange(), focused: hasFocus && isEditable)
    }

    /// Shows or hides ```mermaid source as the caret enters or leaves a block, or focus moves,
    /// and the Markdown syntax of the lines the caret moves to (the rest reads formatted).
    func updateMermaidReveal() {
        var probe = style
        probe.editingSelection = hasFocus && isEditable ? selectedRange() : nil
        guard probe.hiddenMermaid(in: string) != mermaidHidden || revealedNow() != style.revealing else { return }
        restyle()
        controller?.mediaVersion += 1
    }

    /// A click on a diagram: the caret goes to the start of its source, which then shows.
    /// Returns false for read-only text (the diagram stays as it is).
    @discardableResult
    func revealMermaid(at fenceOpen: Int) -> Bool {
        guard isEditable, let f = MarkdownBlocks.mermaidBlocks(in: string).first(where: { $0.open.location == fenceOpen }) else { return false }
        window?.makeFirstResponder(self)
        setSelectedRange(NSRange(location: MarkdownBlocks.mermaidClickCaret(f), length: 0))
        updateMermaidReveal()
        scrollRangeToVisible(selectedRange())
        return true
    }
    /// What the mention chips showed when last styled, to restyle only when a title changes.
    private var chipSignature = ""

    private func currentChipSignature() -> String {
        let text = string
        return MarkdownBlocks.mentionChips(in: text).map { EditorBlockHooks.mentionChip($0, text).map { "\($0.display.text)|\($0.state?.id ?? "")" } ?? "-" }.joined(separator: "\n")
    }

    /// Mention chips show live titles: when the replica changes, restyle if one of them now reads
    /// differently (a rename, a status change, a move), then measure again.
    func watchMentions() {
        guard replicaObserver == nil else { return }
        chipSignature = currentChipSignature()
        replicaObserver = NotificationCenter.default.addObserver(forName: Workspace.didChange, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.string.contains("](") else { return }
                let now = self.currentChipSignature()
                guard now != self.chipSignature else { return }
                self.chipSignature = now
                self.restyle()
                self.controller?.mediaVersion += 1
            }
        }
    }

    /// Restyles when an embedded image arrives, then asks SwiftUI to measure again.
    func watchMedia() {
        guard mediaObserver == nil else { return }
        mediaObserver = NotificationCenter.default.addObserver(forName: MediaCache.didLoad, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if !self.emojiViews.isEmpty { self.layoutInlineEmoji() }
                guard MediaEmbed.find(in: self.string).isEmpty == false else { return }
                self.restyle()
                self.controller?.mediaVersion += 1
            }
        }
        // A Doop canvas with no public image draws as a card instead of a media area, and a
        // changed list of Doop servers (`object` nil) changes which links are Doop's.
        richObserver = NotificationCenter.default.addObserver(forName: RichEmbedCache.didLoad, object: nil, queue: .main) { [weak self] n in
            let url = n.object as? String
            MainActor.assumeIsolated {
                guard let self else { return }
                if let url {
                    // A plain card (or a page preview that failed, EDIT-17) takes less room than media.
                    let cache = RichEmbedCache.shared
                    guard cache.embeds[url]?.isPlainCard == true || (cache.embeds[url] == nil && cache.problem(url) != nil),
                          MarkdownBlocks.linkEmbeds(in: self.string).contains(where: { $0.url == url }) else { return }
                }
                self.restyle()
                self.controller?.mediaVersion += 1
            }
        }
    }

    nonisolated(unsafe) private var richObserver: NSObjectProtocol?

    deinit {
        if let mediaObserver { NotificationCenter.default.removeObserver(mediaObserver) }
        if let richObserver { NotificationCenter.default.removeObserver(richObserver) }
        if let replicaObserver { NotificationCenter.default.removeObserver(replicaObserver) }
        if let settingsObserver { NotificationCenter.default.removeObserver(settingsObserver) }
    }

    nonisolated(unsafe) private var settingsObserver: NSObjectProtocol?

    /// Link underlining and spell check follow my settings without rebuilding the editor (PREF-07, PREF-11).
    func watchSettings() {
        guard settingsObserver == nil else { return }
        settingsObserver = NotificationCenter.default.addObserver(forName: AccountRuntime.editorSettingsChanged, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.linkTextAttributes = AccountRuntime.linkAttributes
                self.updateSpellCheck(editing: self.hasFocus)
                self.needsDisplay = true
            }
        }
    }

    func caretRect() -> CGRect {
        guard let lm = layoutManager, let tc = textContainer else { return .zero }
        let loc = min(selectedRange().location, (string as NSString).length)
        let glyph = lm.glyphIndexForCharacter(at: max(0, loc - 1))
        var r = lm.boundingRect(forGlyphRange: NSRange(location: glyph, length: loc > 0 ? 1 : 0), in: tc)
        if loc == 0 { r = CGRect(x: 0, y: 0, width: 1, height: style.size * 1.4) }
        return r.offsetBy(dx: textContainerOrigin.x, dy: textContainerOrigin.y)
    }

    /// SwiftUI hosts the editor in an unflipped view. A vertically resizable text view that grows
    /// itself (text, media or a caret reveal laid out before SwiftUI measures again) keeps its
    /// own top edge by moving its origin down, and SwiftUI only ever resets the size, so each
    /// growth pushed the text further below its place and over the rows under it (an image
    /// description opened about 61 pt low and dropped another 61 pt on focus). Inside a host the
    /// editor's top stays on the host's top (`HostedEditorFrame`); in a scroll view nothing changes.
    private func pinnedToHost(_ origin: NSPoint, height: CGFloat) -> NSPoint {
        guard let host = superview, !(host is NSClipView) else { return origin }
        return NSPoint(x: origin.x, y: HostedEditorFrame.originY(hostHeight: host.bounds.height, height: height, flipped: host.isFlipped))
    }

    override func setFrameOrigin(_ newOrigin: NSPoint) {
        super.setFrameOrigin(pinnedToHost(newOrigin, height: frame.height))
    }

    override func resize(withOldSuperviewSize oldSize: NSSize) {
        super.resize(withOldSuperviewSize: oldSize)
        let pinned = pinnedToHost(frame.origin, height: frame.height)
        if pinned != frame.origin { super.setFrameOrigin(pinned) }
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        let pinned = pinnedToHost(frame.origin, height: newSize.height)
        if pinned != frame.origin { super.setFrameOrigin(pinned) }
        guard let tc = textContainer, newSize.width > 0, abs(tc.containerSize.width - newSize.width) > 0.5 || abs(style.width - newSize.width) > 0.5 else { return }
        tc.containerSize = CGSize(width: newSize.width, height: .greatestFiniteMagnitude)
        style.width = newSize.width
        if !MediaEmbed.find(in: string).isEmpty { restyle() } else { layoutEmbeds() }
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard window?.firstResponder === self, let controller else { return super.performKeyEquivalent(with: event) }
        if blockKey(event) { return true }
        let mods = event.modifierFlags.intersection([.command, .shift, .option, .control])
        let key = event.charactersIgnoringModifiers?.lowercased() ?? ""
        switch (mods, key) {
        case ([.command], "b"): controller.wrap("**"); return true
        case ([.command], "i"): controller.wrap("*"); return true
        case ([.command], "e"): controller.wrap("`"); return true
        case ([.command, .shift], "x"): controller.wrap("~~"); return true
        case ([.command], "u"): controller.underline(); return true
        case ([.command], "k"): controller.link(); return true
        case ([.command, .shift], "a") where isEditable && MarkdownEditorController.chooseFiles != nil:
            MarkdownEditorController.chooseFiles?(controller); return true
        default: break
        }
        return super.performKeyEquivalent(with: event)
    }

    override func paste(_ sender: Any?) {
        let pb = NSPasteboard.general
        if isEditable, attachFiles(from: pb) { return }
        if selectedRange().length > 0, let s = pb.string(forType: .string), MarkdownEditing.isURL(s), !MarkdownBlocks.inCode(string, at: selectedRange().location) {
            controller?.link(url: s.trimmingCharacters(in: .whitespacesAndNewlines))
            return
        }
        if isEditable, let s = pb.string(forType: .string), controller?.pasteBlocks(s) == true { return }
        pasteAsPlainText(sender)
    }

    /// Files (from Finder) or a bare image (a screenshot) on the pasteboard upload and embed.
    private func attachFiles(from pb: NSPasteboard) -> Bool {
        guard let controller, MarkdownEditorController.uploader != nil else { return false }
        if let urls = pb.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL], !urls.isEmpty {
            for url in urls { if let data = try? Data(contentsOf: url) { controller.attach(data, filename: url.lastPathComponent) } }
            return true
        }
        if pb.string(forType: .string) == nil, let image = NSImage(pasteboard: pb), let tiff = image.tiffRepresentation,
           let png = NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:]) {
            controller.attach(png, filename: "Pasted image.png")
            return true
        }
        return false
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        if isEditable, sender.draggingPasteboard.canReadObject(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) { return .copy }
        return super.draggingEntered(sender)
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        if isEditable, sender.draggingPasteboard.canReadObject(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) { return .copy }
        return super.draggingUpdated(sender)
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let pb = sender.draggingPasteboard
        if isEditable, pb.canReadObject(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) {
            let i = characterIndexForInsertion(at: convert(sender.draggingLocation, from: nil))
            setSelectedRange(NSRange(location: min(i, (string as NSString).length), length: 0))
            return attachFiles(from: pb)
        }
        return super.performDragOperation(sender)
    }

    override func mouseDown(with event: NSEvent) {
        if blockMouseDown(event) { return }
        // A click on a checklist's [ ] ticks it.
        let p = convert(event.locationInWindow, from: nil)
        let i = characterIndexForInsertion(at: p)
        // A click on an inline comment's highlight opens its thread.
        if let c = controller, let n = c.highlights.firstIndex(where: { NSLocationInRange(i, $0) || (i > 0 && NSLocationInRange(i - 1, $0)) }) {
            c.onHighlightClick?(n)
        }
        let ns = string as NSString
        if isEditable, i <= ns.length {
            let line = ns.lineRange(for: NSRange(location: min(i, max(0, ns.length - 1)), length: 0))
            let text = ns.substring(with: line)
            if let r = text.range(of: #"^[ \t]*[-*] \[[ xX]\]"#, options: .regularExpression) {
                let boxEnd = line.location + (String(text[..<r.upperBound]) as NSString).length
                if i >= boxEnd - 3 && i <= boxEnd, let toggled = MarkdownEditing.toggleCheckbox(string, at: i) {
                    applyEdit(MarkdownEdit(toggled, selectedRange()))
                    return
                }
            }
        }
        super.mouseDown(with: event)
    }

    override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if ok { MarkdownEditorController.active = controller; DispatchQueue.main.async { [weak self] in self?.updateMermaidReveal() } }
        if ok { updateSpellCheck(editing: true) }
        return ok
    }

    override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        if ok { controller?.closeSlash(); controller?.toolbar = nil; if MarkdownEditorController.active === controller { MarkdownEditorController.active = nil } }
        if ok { DispatchQueue.main.async { [weak self] in self?.updateMermaidReveal() } }
        if ok { updateSpellCheck(editing: false) }
        return ok
    }

    /// Spell check runs only while the text is being edited (my setting allowing, PREF-11): text
    /// at rest reads like a page, without underlines (round 2). Turning it off clears the marks.
    func updateSpellCheck(editing: Bool) {
        let on = AccountRuntime.spellCheck && editing && isEditable
        if isContinuousSpellCheckingEnabled != on { isContinuousSpellCheckingEnabled = on }
    }

    /// A media line's hidden `![…](…)` source is never marked as misspelled: it takes no room
    /// and is not prose, so an underline there drew over the line above the image.
    override func setSpellingState(_ value: Int, range charRange: NSRange) {
        if value != 0, MediaEmbed.find(in: string).contains(where: { NSIntersectionRange($0.range, charRange).length > 0 }) { return }
        super.setSpellingState(value, range: charRange)
    }
}

struct NativeMarkdownView: NSViewRepresentable {
    static let inset = CGSize(width: 0, height: 2)
    @Binding var text: String
    var size: CGFloat
    var editable: Bool
    let controller: MarkdownEditorController
    var onBegin: () -> Void
    var onEnd: () -> Void
    var onSubmit: (() -> Void)?
    var mediaVersion = 0
    var prompts = false
    var isComment = false

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeNSView(context: Context) -> MarkdownNSTextView {
        let tv = MarkdownNSTextView()
        tv.controller = controller
        controller.view = tv
        tv.delegate = context.coordinator
        tv.isRichText = false
        tv.importsGraphics = false
        tv.allowsUndo = true
        tv.textStorage?.delegate = tv  // tracks my edits for CoEditUndoGuard
        tv.drawsBackground = false
        tv.isAutomaticQuoteSubstitutionEnabled = false
        tv.isAutomaticDashSubstitutionEnabled = false
        tv.isAutomaticTextReplacementEnabled = false
        tv.textContainerInset = Self.inset
        tv.textContainer?.lineFragmentPadding = 0
        tv.textContainer?.widthTracksTextView = true
        tv.isVerticallyResizable = true
        tv.isHorizontallyResizable = false
        tv.linkTextAttributes = AccountRuntime.linkAttributes
        tv.isContinuousSpellCheckingEnabled = false  // only while editing (`updateSpellCheck`, PREF-11)
        tv.style.size = size
        tv.style.prompts = prompts
        tv.string = text
        tv.isEditable = editable
        // Read-only or not, text reads formatted; an editor shows syntax only where the caret is.
        tv.style.reading = true
        tv.isSelectable = true
        tv.restyle()
        tv.watchMedia()
        tv.watchSettings()
        tv.watchMentions()
        return tv
    }

    func updateNSView(_ tv: MarkdownNSTextView, context: Context) {
        context.coordinator.parent = self
        tv.onSubmit = onSubmit
        tv.isComment = isComment
        tv.isEditable = editable
        if tv.string != text {
            // Only the changed span, so the caret stays put when a co-editor's text arrives.
            tv.replaceKeepingSelection(text)
            tv.restyle()
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView tv: MarkdownNSTextView, context: Context) -> CGSize? {
        let width = proposal.width ?? 480
        guard let lm = tv.layoutManager, let tc = tv.textContainer else { return nil }
        // Measure at the proposed width, then put the container back to the view's real
        // width: SwiftUI also proposes probe widths, and the frame may not change afterwards.
        let hasMedia = !MediaEmbed.find(in: tv.string).isEmpty
        let real = tv.frame.width > 0 ? tv.frame.width : width
        func layout(at w: CGFloat) {
            tc.containerSize = CGSize(width: w, height: .greatestFiniteMagnitude)
            if abs(tv.style.width - w) > 0.5 { tv.style.width = w; if hasMedia { tv.restyle() } }
            lm.ensureLayout(for: tc)
        }
        layout(at: width)
        let embeds = tv.layoutEmbeds()
        let h = max(lm.usedRect(for: tc).height + Self.inset.height * 2, embeds + 6, size * 1.45 + Self.inset.height * 2)
        if abs(real - width) > 0.5 { layout(at: real); tv.layoutEmbeds() }
        return CGSize(width: width, height: ceil(h))
    }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: NativeMarkdownView
        init(_ parent: NativeMarkdownView) { self.parent = parent }

        func textDidBeginEditing(_ notification: Notification) { parent.onBegin() }

        func textDidEndEditing(_ notification: Notification) {
            parent.controller.closeSlash()
            // Tables typed into get their columns lined up again before saving.
            if let tv = notification.object as? MarkdownNSTextView, tv.isEditable {
                let tidy = MarkdownBlocks.tidyTables(tv.string)
                if tidy != tv.string { tv.applyEdit(MarkdownEdit(tidy, NSRange(location: min(tv.selectedRange().location, (tidy as NSString).length), length: 0))) }
            }
            parent.onEnd()
        }

        func textView(_ textView: NSTextView, shouldChangeTextIn range: NSRange, replacementString text: String?) -> Bool {
            if let tv = textView as? MarkdownNSTextView {
                let undo = tv.undoManager
                tv.lastTyped = undo?.isUndoing == true || undo?.isRedoing == true ? nil : text
            }
            return true
        }

        func textDidChange(_ notification: Notification) {
            guard let tv = notification.object as? MarkdownNSTextView else { return }
            AccountRuntime.convertEmoticons(in: tv)  // PREF-04
            tv.restyle()
            parent.text = tv.string
            parent.controller.updateSlash(text: tv.string, caret: tv.selectedRange().location, caretRect: tv.caretRect())
        }

        func textViewDidChangeSelection(_ notification: Notification) {
            guard let tv = notification.object as? MarkdownNSTextView else { return }
            if parent.controller.selection != tv.selectedRange() { parent.controller.selection = tv.selectedRange() }
            parent.controller.selectionChanged()
            DispatchQueue.main.async { tv.updateMermaidReveal() }
            guard parent.controller.slash != nil else { return }
            parent.controller.updateSlash(text: tv.string, caret: tv.selectedRange().location, caretRect: tv.caretRect())
        }

        /// The caret never stops inside a live mention chip (EditorBlocks+Editor.swift).
        func textView(_ textView: NSTextView, willChangeSelectionFromCharacterRange old: NSRange, toCharacterRange new: NSRange) -> NSRange {
            (textView as? MarkdownNSTextView)?.selectionToChange(new, from: old) ?? new
        }

        func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
            guard let tv = textView as? MarkdownNSTextView else { return false }
            let c = parent.controller
            if c.slash != nil {
                switch selector {
                case #selector(NSResponder.insertTab(_:)): c.pickHighlighted(); return true
                case #selector(NSResponder.moveDown(_:)): c.moveHighlight(1); return true
                case #selector(NSResponder.moveUp(_:)): c.moveHighlight(-1); return true
                case #selector(NSResponder.cancelOperation(_:)): c.cancelSlash(); return true
                default: break
                }
            }
            // Delete beside a live mention chip takes the whole chip.
            if selector == #selector(NSResponder.deleteBackward(_:)) || selector == #selector(NSResponder.deleteForward(_:)),
               tv.deleteWholeChip(backward: selector == #selector(NSResponder.deleteBackward(_:))) { return true }
            // Tab and Shift-Tab walk table cells.
            if selector == #selector(NSResponder.insertTab(_:)) || selector == #selector(NSResponder.insertBacktab(_:)),
               let e = MarkdownBlocks.nextCell(tv.string, selection: tv.selectedRange(), backward: selector == #selector(NSResponder.insertBacktab(_:))) {
                tv.applyEdit(e); return true
            }
            switch selector {
            case #selector(NSResponder.insertNewline(_:)):
                // The same decision as automation's `type` (EditorKeys, PREF-05).
                let mods = NSApp.currentEvent?.modifierFlags ?? []
                switch EditorKeys.returnAction(command: false, shift: mods.contains(.shift), menuOpen: c.slash != nil, isComment: tv.isComment,
                                               submitOnEnter: AccountRuntime.submitOnEnter, canSubmit: tv.onSubmit != nil) {
                case .pickMenuItem: c.pickHighlighted(); return true
                case .submit: tv.onSubmit?(); return true
                case .blockCommand, .newline:
                    if let e = MarkdownEditing.newline(tv.string, caret: tv.selectedRange().location) { tv.applyEdit(e); return true }
                }
            case #selector(NSResponder.insertTab(_:)):
                if let e = MarkdownEditing.indent(tv.string, selection: tv.selectedRange(), outdent: false) { tv.applyEdit(e); return true }
            case #selector(NSResponder.insertBacktab(_:)):
                if let e = MarkdownEditing.indent(tv.string, selection: tv.selectedRange(), outdent: true) { tv.applyEdit(e); return true }
            default: break
            }
            return false
        }

        func textView(_ textView: NSTextView, clickedOnLink link: Any, at charIndex: Int) -> Bool {
            (textView as? MarkdownNSTextView)?.blockLink(link, at: charIndex) ?? false
        }
    }
}

#else

typealias MarkdownNativeTextView = MarkdownUITextView

final class MarkdownUITextView: UITextView, MarkdownTextHost {
    var controller: MarkdownEditorController?
    var style = MarkdownStyler.Style()
    var onSubmit: (() -> Void)?
    var isComment = false
    /// What the pending change inserts, nil for undo and redo (emoticons, PREF-04).
    var lastTyped: String?
    var onChange: (() -> Void)?

    var markdown: String { text ?? "" }
    var selection: NSRange { selectedRange }
    var hasFocus: Bool { isFirstResponder }
    private var embedViews: [String: UIView] = [:]
    private var emojiViews: [String: InlineEmojiView] = [:]
    private var bulletViews: [UILabel] = []
    nonisolated(unsafe) private var mediaObserver: NSObjectProtocol?

    func setSelection(_ r: NSRange) { selectedRange = r }

    func applyEdit(_ e: MarkdownEdit) {
        let old = (text ?? "") as NSString, new = e.text as NSString
        var start = 0
        while start < old.length, start < new.length, old.character(at: start) == new.character(at: start) { start += 1 }
        var oldEnd = old.length, newEnd = new.length
        while oldEnd > start, newEnd > start, old.character(at: oldEnd - 1) == new.character(at: newEnd - 1) { oldEnd -= 1; newEnd -= 1 }
        let range = NSRange(location: start, length: oldEnd - start)
        if let from = position(from: beginningOfDocument, offset: range.location),
           let to = position(from: from, offset: range.length), let tr = textRange(from: from, to: to) {
            replace(tr, withText: new.substring(with: NSRange(location: start, length: newEnd - start)))
        }
        selectedRange = e.selection
        onChange?()
    }

    func restyle() {
        let sel = selectedRange
        MarkdownStyler.apply(to: textStorage, style: style)
        controller?.shadeTints(textStorage)
        controller?.shadeHighlights(textStorage)
        typingAttributes = [.font: Typeface.platform(style.size), .foregroundColor: style.text]
        selectedRange = sel
        layoutEmbeds()
    }

    @discardableResult
    func layoutEmbeds() -> CGFloat {
        let origin = CGPoint(x: textContainerInset.left, y: textContainerInset.top)
        let placements = EmbedLayout.placements(text: markdown, layoutManager: layoutManager, container: textContainer, origin: origin)
        var live = Set<String>(), bottom: CGFloat = 0
        for p in placements {
            live.insert(p.key)
            let view = embedViews[p.key] ?? EmbedViews.make(p.embed)
            embedViews[p.key] = view
            if view.superview !== self { addSubview(view) }
            view.frame = p.frame
            EmbedViews.update(view, p.embed)
            bottom = max(bottom, p.frame.maxY)
        }
        for (key, view) in embedViews where !live.contains(key) { view.removeFromSuperview(); embedViews[key] = nil }
        InlineEmoji.layout(in: self, storage: textStorage, layoutManager: layoutManager, container: textContainer,
                           origin: origin, size: style.size, views: &emojiViews)
        layoutBullets(origin: origin)
        return bottom
    }

    /// Read-only list markers as bullets: a "•" over each marker the styler cleared.
    private func layoutBullets(origin: CGPoint) {
        var used = 0
        textStorage.enumerateAttribute(.readingBullet, in: NSRange(location: 0, length: textStorage.length)) { value, range, _ in
            guard value != nil else { return }
            let glyphs = layoutManager.glyphRange(forCharacterRange: NSRange(location: range.location, length: 1), actualCharacterRange: nil)
            let rect = layoutManager.boundingRect(forGlyphRange: glyphs, in: textContainer).offsetBy(dx: origin.x, dy: origin.y)
            if used == bulletViews.count { bulletViews.append(UILabel()) }
            let label = bulletViews[used]
            used += 1
            label.text = "•"
            label.font = Typeface.platform(style.size)
            label.textColor = style.soft
            label.sizeToFit()
            label.center = CGPoint(x: rect.midX, y: rect.midY)
            if label.superview !== self { addSubview(label) }
        }
        for extra in bulletViews.dropFirst(used) { extra.removeFromSuperview() }
        bulletViews.removeLast(bulletViews.count - used)
    }

    func watchMedia() {
        guard mediaObserver == nil else { return }
        mediaObserver = NotificationCenter.default.addObserver(forName: MediaCache.didLoad, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if !self.emojiViews.isEmpty { self.layoutEmbeds() }
                guard MediaEmbed.find(in: self.markdown).isEmpty == false else { return }
                self.restyle()
                self.controller?.mediaVersion += 1
            }
        }
    }

    deinit {
        if let mediaObserver { NotificationCenter.default.removeObserver(mediaObserver) }
        if let settingsObserver { NotificationCenter.default.removeObserver(settingsObserver) }
    }

    nonisolated(unsafe) private var settingsObserver: NSObjectProtocol?

    /// Link underlining and spell check follow my settings without rebuilding the editor.
    func watchSettings() {
        guard settingsObserver == nil else { return }
        settingsObserver = NotificationCenter.default.addObserver(forName: AccountRuntime.editorSettingsChanged, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.linkTextAttributes = AccountRuntime.linkAttributes
                self.spellCheckingType = AccountRuntime.spellCheck ? .yes : .no
            }
        }
    }

    func caret() -> CGRect {
        guard let end = selectedTextRange?.end else { return .zero }
        return caretRect(for: end)
    }

    override var keyCommands: [UIKeyCommand]? {
        [UIKeyCommand(input: "b", modifierFlags: .command, action: #selector(bold)),
         UIKeyCommand(input: "i", modifierFlags: .command, action: #selector(italic)),
         UIKeyCommand(input: "e", modifierFlags: .command, action: #selector(code)),
         UIKeyCommand(input: "x", modifierFlags: [.command, .shift], action: #selector(strike)),
         UIKeyCommand(input: "u", modifierFlags: [.command], action: #selector(underlineText)),
         UIKeyCommand(input: "k", modifierFlags: .command, action: #selector(makeLink)),
         UIKeyCommand(input: "\r", modifierFlags: .command, action: #selector(submit))]
    }

    @objc private func bold() { controller?.wrap("**") }
    @objc private func italic() { controller?.wrap("*") }
    @objc private func code() { controller?.wrap("`") }
    @objc private func strike() { controller?.wrap("~~") }
    @objc private func underlineText() { controller?.underline() }
    @objc private func makeLink() { controller?.link() }
    @objc private func submit() { onSubmit?() }

    override func paste(_ sender: Any?) {
        if selectedRange.length > 0, let s = UIPasteboard.general.string, MarkdownEditing.isURL(s), !MarkdownBlocks.inCode(markdown, at: selectedRange.location) {
            controller?.link(url: s.trimmingCharacters(in: .whitespacesAndNewlines))
            return
        }
        if isEditable, let s = UIPasteboard.general.string, controller?.pasteBlocks(s) == true { return }
        let pb = UIPasteboard.general
        if isEditable, !pb.hasStrings, let image = pb.image, let png = image.pngData(), MarkdownEditorController.uploader != nil {
            controller?.attach(png, filename: "Pasted image.png")
            return
        }
        if let s = pb.string { insertText(s) } else { super.paste(sender) }
    }
}

struct NativeMarkdownView: UIViewRepresentable {
    static let inset = CGSize(width: 0, height: 2)
    @Binding var text: String
    var size: CGFloat
    var editable: Bool
    let controller: MarkdownEditorController
    var onBegin: () -> Void
    var onEnd: () -> Void
    var onSubmit: (() -> Void)?
    var mediaVersion = 0
    var prompts = false
    var isComment = false

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> MarkdownUITextView {
        let tv = MarkdownUITextView()
        tv.controller = controller
        controller.view = tv
        tv.delegate = context.coordinator
        tv.isScrollEnabled = false
        tv.backgroundColor = .clear
        tv.textContainerInset = UIEdgeInsets(top: Self.inset.height, left: 0, bottom: Self.inset.height, right: 0)
        tv.textContainer.lineFragmentPadding = 0
        tv.autocorrectionType = .default
        tv.smartQuotesType = .no
        tv.smartDashesType = .no
        tv.linkTextAttributes = AccountRuntime.linkAttributes
        tv.spellCheckingType = AccountRuntime.spellCheck ? .yes : .no
        tv.style.size = size
        tv.style.prompts = prompts
        tv.text = text
        tv.isEditable = editable
        tv.style.reading = !editable
        tv.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        tv.restyle()
        tv.watchMedia()
        tv.watchSettings()
        tv.onChange = { [weak tv, weak coordinator = context.coordinator] in
            guard let tv, let coordinator else { return }
            coordinator.changed(tv)
        }
        return tv
    }

    func updateUIView(_ tv: MarkdownUITextView, context: Context) {
        context.coordinator.parent = self
        tv.isComment = isComment
        tv.onSubmit = onSubmit
        tv.isEditable = editable
        if tv.text != text || tv.style.reading == editable {
            if tv.text != text { tv.text = text }
            tv.style.reading = !editable
            tv.restyle()
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView tv: MarkdownUITextView, context: Context) -> CGSize? {
        let width = proposal.width ?? 320
        if abs(tv.style.width - width) > 0.5 {
            tv.style.width = width
            if !MediaEmbed.find(in: tv.markdown).isEmpty { tv.restyle() }
        }
        let fit = tv.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude))
        return CGSize(width: width, height: max(fit.height, tv.layoutEmbeds() + 6, size * 1.45))
    }

    @MainActor
    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: NativeMarkdownView
        init(_ parent: NativeMarkdownView) { self.parent = parent }

        func textViewDidBeginEditing(_ textView: UITextView) {
            MarkdownEditorController.active = parent.controller
            parent.onBegin()
        }

        func textViewDidEndEditing(_ textView: UITextView) {
            parent.controller.closeSlash()
            if MarkdownEditorController.active === parent.controller { MarkdownEditorController.active = nil }
            parent.onEnd()
        }

        func textViewDidChange(_ textView: UITextView) {
            guard let tv = textView as? MarkdownUITextView else { return }
            changed(tv)
        }

        func textViewDidChangeSelection(_ textView: UITextView) {
            if parent.controller.selection != textView.selectedRange { parent.controller.selection = textView.selectedRange }
            parent.controller.selectionChanged()
        }

        func changed(_ tv: MarkdownUITextView) {
            AccountRuntime.convertEmoticons(in: tv)
            tv.restyle()
            parent.text = tv.text ?? ""
            parent.controller.updateSlash(text: tv.text ?? "", caret: tv.selectedRange.location, caretRect: tv.caret())
        }

        func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
            guard let tv = textView as? MarkdownUITextView else { return true }
            tv.lastTyped = tv.undoManager?.isUndoing == true || tv.undoManager?.isRedoing == true ? nil : text
            let c = parent.controller
            if text == "\n" {
                switch EditorKeys.returnAction(command: false, shift: false, menuOpen: c.slash != nil, isComment: tv.isComment,
                                               submitOnEnter: AccountRuntime.submitOnEnter, canSubmit: tv.onSubmit != nil) {
                case .pickMenuItem: c.pickHighlighted(); return false
                case .submit: tv.onSubmit?(); return false
                case .blockCommand, .newline:
                    if range.length == 0, let e = MarkdownEditing.newline(tv.markdown, caret: range.location) { tv.applyEdit(e); return false }
                }
            }
            if text == "\t", let e = MarkdownEditing.indent(tv.markdown, selection: range, outdent: false) { tv.applyEdit(e); return false }
            return true
        }
    }
}

#endif
