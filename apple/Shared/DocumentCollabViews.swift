import SwiftUI
import Observation
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

// Live co-editing, version history, authorship, heading links and print for pages (DOC-07, 08,
// 09, 15, 17). The server merges body writes and keeps the revisions (server/src/doc_collab.rs);
// the kit keeps an open editor in step (DocumentCollab.swift). These views and hooks only call them.

/// Page collaboration state that outlives a view.
@MainActor
@Observable
final class DocumentCollabUI {
    static let shared = DocumentCollabUI()
    /// The page whose version history is open, its versions, and the one picked.
    var historyFor: String?
    var versions: [DocumentRevision] = []
    var versionIndex = 0
    var historyError: String?
    var historyLoaded = false
    /// Pages showing who wrote what, with the last authorship fetched for each.
    var authorshipOn: Set<String> = []
    var authorship: [String: DocumentAuthorship] = [:]
    /// A heading a link asked for, scrolled to once the page's editor is on screen.
    var pendingHeading: (documentId: String, anchor: String)?
    /// The last PDF written for a page (print to PDF).
    var lastPDF: URL?
    /// The heading under the pointer, whose link button shows in the margin (DOC-15).
    var hoverHeading: (documentId: String, anchor: String)?
    @ObservationIgnored var overGutter = false

    /// The pointer moved over a page's body editor (its coordinates): show the heading's link button.
    func hover(_ documentId: String, _ phase: HoverPhase) {
        switch phase {
        case .active(let p):
            #if os(macOS)
            guard let tv = MarkdownEditorController.named(DocumentPage.bodyEditor)?.view as? MarkdownNSTextView else { return }
            let h = DocumentOutline.headings(in: tv.string).first { h in tv.lineRect(h.range).map { p.y >= $0.minY - 4 && p.y <= $0.maxY + 4 } ?? false }
            if h?.slug != hoverHeading?.anchor { hoverHeading = h.map { (documentId, $0.slug) } }
            #endif
        case .ended:
            Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(350))
                if !self.overGutter { self.hoverHeading = nil }
            }
        }
    }

    /// The margin button's click: copies the heading's link.
    @discardableResult
    func copyHoveredHeading(_ app: AppModel) -> String? {
        guard let h = hoverHeading, let d = app.workspace.documents[h.documentId],
              let heading = DocumentOutline.heading(h.anchor, in: d.body) else { return nil }
        let link = DocumentOutline.link(document: d.id, heading: heading)
        app.copy(link)
        LifecycleUI.shared.show("Link to “\(heading.title)” copied")
        return link
    }

    func openHistory(_ app: AppModel, _ id: String) {
        historyFor = id
        versions = []
        versionIndex = 0
        historyLoaded = false
        historyError = nil
        Task { await loadHistory(app, id) }
    }

    func loadHistory(_ app: AppModel, _ id: String) async {
        do {
            let v = try await app.sync.documentRevisions(id)
            guard historyFor == id else { return }
            versions = v
            versionIndex = v.count > 1 ? 1 : 0
            historyError = v.isEmpty ? "No versions recorded yet." : nil
        } catch {
            historyError = "Couldn't load the history: \(error.localizedDescription)"
        }
        historyLoaded = true
    }

    /// "Restore this version": a new revision with the picked one's text.
    @discardableResult
    func restorePicked(_ app: AppModel) -> DocumentRevision? {
        guard let id = historyFor, versions.indices.contains(versionIndex) else { return nil }
        let v = versions[versionIndex]
        guard !v.current else { return nil }
        app.workspace.restoreDocumentRevision(id, v)
        historyFor = nil
        return v
    }

    func toggleAuthorship(_ app: AppModel, _ id: String) {
        if authorshipOn.contains(id) { authorshipOn.remove(id); applyTints(app, id) } else {
            authorshipOn.insert(id)
            Task { await refreshAuthorship(app, id) }
        }
    }

    func refreshAuthorship(_ app: AppModel, _ id: String) async {
        guard authorshipOn.contains(id) else { return }
        if let a = try? await app.sync.documentAuthorship(id) { authorship[id] = a }
        applyTints(app, id)
    }

    /// Tints the open body editor by writer when the overlay is on (and the editor shows the
    /// text the authorship was computed for).
    func applyTints(_ app: AppModel, _ id: String) {
        guard let c = MarkdownEditorController.named(DocumentPage.bodyEditor) else { return }
        let ws = app.workspace
        var tints: [(range: NSRange, color: PlatformColor)] = []
        if authorshipOn.contains(id), let a = authorship[id], ws.documents[id]?.revision == a.revision, c.text == ws.documents[id]?.body {
            let colors = Self.colors(a)
            let text = c.text as NSString
            for s in a.spans where NSMaxRange(s.range) <= text.length {
                let color = (colors[s.actorId ?? "-"] ?? Self.palette[0]).withAlphaComponent(0.24)
                // Tint the writing, not the line breaks (a tinted break paints the whole line).
                var start = s.start
                for i in s.start...NSMaxRange(s.range) where i == NSMaxRange(s.range) || text.character(at: i) == 10 {
                    if i > start { tints.append((NSRange(location: start, length: i - start), color)) }
                    start = i + 1
                }
            }
        }
        c.tints = tints
        c.restyleNow()
    }

    /// Distinct colours for a page's writers, in the order they appear in it.
    static let palette: [PlatformColor] = ["#4C8DF6", "#F2994A", "#27AE60", "#EB5757", "#9B51E0", "#00B5AD", "#F2C94C", "#8A8F98"].map { PlatformColor(hexString: $0) }

    static func colors(_ a: DocumentAuthorship) -> [String: PlatformColor] {
        var out: [String: PlatformColor] = [:]
        for s in a.spans where out[s.actorId ?? "-"] == nil { out[s.actorId ?? "-"] = palette[out.count % palette.count] }
        return out
    }
}

extension MarkdownEditorController {
    /// Draws `tints` (under inline-comment highlights).
    func shadeTints(_ storage: NSTextStorage) {
        let n = storage.length
        for t in tints where NSMaxRange(t.range) <= n { storage.addAttribute(.backgroundColor, value: t.color, range: t.range) }
    }

    func restyleNow() {
        #if os(macOS)
        (view as? MarkdownNSTextView)?.restyle()
        #else
        (view as? MarkdownUITextView)?.restyle()
        #endif
    }

    /// Selects a heading's line and scrolls it into view (a heading link was opened).
    @discardableResult
    func reveal(_ heading: DocumentHeading) -> Bool {
        #if os(macOS)
        guard let tv = view as? MarkdownNSTextView, NSMaxRange(heading.range) <= (tv.string as NSString).length else { return false }
        tv.setSelectedRange(NSRange(location: heading.range.location, length: 0))
        tv.scrollRangeToVisible(heading.range)
        if let lm = tv.layoutManager, let tc = tv.textContainer {
            let glyphs = lm.glyphRange(forCharacterRange: heading.range, actualCharacterRange: nil)
            var rect = lm.boundingRect(forGlyphRange: glyphs, in: tc)
            rect.origin.y += tv.textContainerOrigin.y
            // Bring the heading to the top of the page's scroll view, as the link's target.
            if let sv = tv.enclosingScrollView, let doc = sv.documentView {
                let r = tv.convert(rect, to: doc)
                let clip = sv.contentView
                let y = doc.isFlipped ? r.minY - 24 : r.maxY + 24 - clip.bounds.height
                let maxY = max(0, doc.frame.height - clip.bounds.height)
                clip.scroll(to: NSPoint(x: clip.bounds.origin.x, y: min(max(0, y), maxY)))
                sv.reflectScrolledClipView(clip)
            } else {
                rect.size.height = max(rect.height, 200)
                tv.scrollToVisible(rect)
            }
        }
        return true
        #else
        guard let tv = view as? MarkdownUITextView else { return false }
        tv.selectedRange = NSRange(location: heading.range.location, length: 0)
        tv.scrollRangeToVisible(heading.range)
        return true
        #endif
    }
}

/// A heading's link button in the margin, beside the heading under the pointer (DOC-15).
struct HeadingLinkGutter: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        #if os(macOS)
        let ui = DocumentCollabUI.shared
        if let hover = ui.hoverHeading, hover.documentId == documentId,
           let tv = MarkdownEditorController.named(DocumentPage.bodyEditor)?.view as? MarkdownNSTextView,
           let h = DocumentOutline.heading(hover.anchor, in: tv.string), let rect = tv.lineRect(h.range) {
            Button { ui.copyHoveredHeading(app) } label: {
                Glyph(name: "link", size: 13).foregroundStyle(Color.cText3)
                    .frame(width: 24, height: 24)
                    .background(Color.cHover, in: RoundedRectangle(cornerRadius: 5))
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("Copy link to heading")
            .onHover { ui.overGutter = $0; if !$0 { ui.hoverHeading = nil } }
            .offset(x: -32, y: rect.midY - 12)
        }
        #endif
    }
}

#if os(macOS)
extension MarkdownNSTextView {
    /// Where a range's first line sits in the view (flipped, like SwiftUI).
    func lineRect(_ range: NSRange) -> CGRect? {
        guard let lm = layoutManager, let tc = textContainer, NSMaxRange(range) <= (string as NSString).length else { return nil }
        let glyphs = lm.glyphRange(forCharacterRange: NSRange(location: range.location, length: max(1, min(range.length, 1))), actualCharacterRange: nil)
        var rect = lm.lineFragmentRect(forGlyphAt: glyphs.location, effectiveRange: nil)
        rect.origin.y += textContainerOrigin.y
        return rect
    }

    /// Sets the text by replacing only the span that differs, keeping the caret and selection
    /// where they were relative to the text around them. The change goes around undo, so ⌘Z
    /// undoes only my own edits; when it lands inside text my undo steps would touch, the undo
    /// history is cleared instead of letting ⌘Z change the wrong characters (TangentKit
    /// `CoEditUndoGuard`, DOC-07).
    func replaceKeepingSelection(_ text: String) {
        guard let storage = textStorage else { string = text; return }
        guard let splice = TextSplice(from: string, to: text) else { return }
        let sel = selectedRanges.map(\.rangeValue)
        applyingIncoming = true
        storage.replaceCharacters(in: splice.range, with: splice.replacement)
        applyingIncoming = false
        if undoGuard.remote(splice.range, length: splice.length) {
            breakUndoCoalescing()
            undoManager?.removeAllActions()
        }
        setSelectedRanges(sel.map { NSValue(range: splice.map($0)) }, affinity: .downstream, stillSelecting: false)
    }

    /// "Copy link to heading" on a heading line (DOC-15).
    func headingMenu(_ base: NSMenu?, _ event: NSEvent) -> NSMenu? {
        guard let controller, let link = controller.headingLink else { return base }
        let i = characterIndexForInsertion(at: convert(event.locationInWindow, from: nil))
        guard let h = DocumentOutline.headings(in: string).first(where: { i >= $0.range.location && i <= NSMaxRange($0.range) }) else { return base }
        let menu = base ?? NSMenu()
        menu.insertItem(BlockMenuItem("Copy link to heading") { link(h) }, at: 0)
        menu.insertItem(.separator(), at: 1)
        return menu
    }
}

extension MarkdownNSTextView: @preconcurrency NSTextStorageDelegate {
    /// Every change of the text that is mine (typing, paste, formatting, undo, redo) widens
    /// what my undo steps reach (`CoEditUndoGuard`); a co-editor's change put in by
    /// `replaceKeepingSelection` is not counted.
    func textStorage(_ textStorage: NSTextStorage, didProcessEditing editedMask: NSTextStorageEditActions, range editedRange: NSRange, changeInLength delta: Int) {
        guard editedMask.contains(.editedCharacters), !applyingIncoming else { return }
        undoGuard.local(NSRange(location: editedRange.location, length: editedRange.length - delta), length: editedRange.length)
    }
}
#endif

// MARK: - Version history (DOC-08)

struct DocumentHistoryDialog: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ws = app.workspace
        @Bindable var ui = DocumentCollabUI.shared
        let versions = ui.versions
        let pick = versions.indices.contains(ui.versionIndex) ? versions[ui.versionIndex] : nil
        let previous = versions.indices.contains(ui.versionIndex + 1) ? versions[ui.versionIndex + 1] : nil
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Glyph(name: "history", size: 15).foregroundStyle(Color.cText2)
                Text("Version history").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                if let d = ws.documents[documentId] { Text(d.title).font(.inter(13)).foregroundStyle(Color.cText3).lineLimit(1) }
                Spacer()
                Button { ui.historyFor = nil } label: { Glyph(name: "x", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24) }
                    .buttonStyle(.plain).help("Close (Esc)").keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 16).frame(height: 48)
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            HStack(spacing: 0) {
                ScrollView {
                    VStack(spacing: 2) {
                        if !ui.historyLoaded { Text("Loading…").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 16) }
                        if let e = ui.historyError { Text(e).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(16) }
                        ForEach(Array(versions.enumerated()), id: \.element.id) { i, v in
                            Button { ui.versionIndex = i } label: { row(v, on: i == ui.versionIndex) }.buttonStyle(.plain)
                        }
                    }
                    .padding(8)
                }
                .frame(width: 260)
                Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline)
                VStack(alignment: .leading, spacing: 0) {
                    ScrollView {
                        Text(Self.changes(from: previous?.body, to: pick?.body ?? ""))
                            .font(.inter(14)).foregroundStyle(Color.cText)
                            .frame(maxWidth: .infinity, alignment: .topLeading).padding(20)
                            .textSelection(.enabled)
                    }
                    HStack(spacing: 10) {
                        if let pick {
                            HStack(spacing: 5) {
                                RoundedRectangle(cornerRadius: 2).fill(Color.green.opacity(0.28)).frame(width: 10, height: 10)
                                Text(previous == nil ? "First version" : "Added since the version before").font(.inter(12)).foregroundStyle(Color.cText3)
                            }
                            Text(pick.current ? "· This is the current version" : "· Restoring keeps every version; it becomes the newest")
                                .font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                        Spacer()
                        Button("Restore this version") { ui.restorePicked(app) }
                            .disabled(pick == nil || pick?.current == true || !ws.canEditDocument(documentId))
                            .keyboardShortcut(.defaultAction)
                    }
                    .padding(.horizontal, 16).frame(height: 48)
                    .overlay(alignment: .top) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                }
            }
        }
        .frame(width: 820, height: 500)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.18), radius: 24, y: 10)
    }

    private func row(_ v: DocumentRevision, on: Bool) -> some View {
        let user = v.actorId.flatMap { app.workspace.users[$0] }
        return HStack(alignment: .top, spacing: 8) {
            Avatar(user: user, size: 18)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(user?.name ?? (v.actorKind == .automation ? "Tangent" : "Someone")).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    if v.actorKind != .person { Self.badge(v.actorKind.title, Color.cText2) }
                    if v.current { Self.badge("Current", Color.cAccent) }
                }
                Text(DateText.relative(v.date) + (v.restoredFrom != nil ? " · restored an earlier version" : ""))
                    .font(.inter(12)).foregroundStyle(Color.cText3)
                Text(v.body.isEmpty ? "Empty" : v.body.replacingOccurrences(of: "\n", with: " "))
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            Spacer(minLength: 0)
        }
        .padding(8)
        .background(on ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 7))
        .contentShape(Rectangle())
    }

    static func badge(_ text: String, _ color: Color) -> some View {
        Text(text).font(.inter(11, .medium)).foregroundStyle(color)
            .padding(.horizontal, 5).padding(.vertical, 1).background(color.opacity(0.12), in: Capsule())
    }

    /// The version's text with what it added since `old` tinted and what it removed struck out.
    static func changes(from old: String?, to new: String) -> AttributedString {
        if new.isEmpty && (old ?? "").isEmpty { return AttributedString("Empty page") }
        guard let old else { return AttributedString(new) }
        let a = Array(old), b = Array(new)
        var out = AttributedString()
        var ai = 0, bi = 0
        for h in TextMerge.diff(a, b) + [TextMerge.Hunk(a0: a.count, a1: a.count, b0: b.count, b1: b.count)] {
            if h.b0 > bi { out += AttributedString(String(b[bi..<h.b0])) }
            if h.a1 > h.a0 {
                var del = AttributedString(String(a[h.a0..<h.a1]))
                del.swiftUI.strikethroughStyle = .single
                del.swiftUI.foregroundColor = Color.red.opacity(0.75)
                out += del
            }
            if h.b1 > h.b0 {
                var ins = AttributedString(String(b[h.b0..<h.b1]))
                ins.swiftUI.backgroundColor = Color.green.opacity(0.28)
                out += ins
            }
            ai = h.a1
            bi = h.b1
        }
        _ = ai
        return out
    }
}

// MARK: - Authorship legend (DOC-09)

struct DocumentAuthorshipLegend: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ws = app.workspace
        let ui = DocumentCollabUI.shared
        if ui.authorshipOn.contains(documentId) {
            HStack(spacing: 12) {
                Text("Authorship").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                if let a = ui.authorship[documentId] {
                    let colors = DocumentCollabUI.colors(a)
                    ForEach(Array(a.writers.enumerated()), id: \.offset) { _, w in
                        HStack(spacing: 5) {
                            RoundedRectangle(cornerRadius: 3).fill(Color(colors[w.actorId ?? "-"] ?? DocumentCollabUI.palette[0]).opacity(0.5)).frame(width: 12, height: 12)
                            Text(w.actorId.flatMap { ws.users[$0]?.name } ?? "Tangent").font(.inter(12)).foregroundStyle(Color.cText2)
                            if w.kind != .person { Text(w.kind.title).font(.inter(11)).foregroundStyle(Color.cText3) }
                        }
                    }
                } else {
                    Text("Loading…").font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer()
                Button("Hide") { ui.toggleAuthorship(app, documentId) }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3)
            }
            .padding(.horizontal, 10).frame(height: 30)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 7))
        }
    }
}

// MARK: - Page menu items

/// The page menu's version history, authorship, heading links and print items.
struct DocumentCollabMenuItems: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ws = app.workspace
        let ui = DocumentCollabUI.shared
        if let d = ws.documents[documentId] {
            Divider()
            Button("Version history") { ui.openHistory(app, d.id) }
            Button(ui.authorshipOn.contains(d.id) ? "Hide authorship" : "Show authorship") { ui.toggleAuthorship(app, d.id) }
            let headings = DocumentOutline.headings(in: d.body)
            if !headings.isEmpty {
                Menu("Copy link to section") {
                    ForEach(headings) { h in
                        Button(String(repeating: "  ", count: h.level - 1) + h.title) { app.copy(DocumentOutline.link(document: d.id, heading: h)) }
                    }
                }
            }
            #if os(macOS)
            Button("Print…") { DocumentPrinter.print(app, d.id) }
            Button("Export as PDF…") { DocumentPrinter.exportPDF(app, d.id) }
            #endif
        }
    }
}
