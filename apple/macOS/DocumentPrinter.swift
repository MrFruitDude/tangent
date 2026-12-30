import AppKit
import TangentKit

/// Print and PDF export of a page (DOC-17): the kit lays the page out for paper
/// (`PrintableDocument`: wide tables split into parts that repeat the first column, comments as
/// numbered endnotes with markers where their quote is); this draws it with TextKit and prints it
/// with `NSPrintOperation`. Page breaks never cut a table, a code block or a quote, and never
/// leave a heading alone at the bottom of a page.
struct PrintFailure: Error { let message: String }

@MainActor
enum DocumentPrinter {
    /// Marks text that must stay on one page (`keep`) or with what follows (`heading`).
    static let keepKey = NSAttributedString.Key("TangentPrintKeep")

    static let margin: CGFloat = 54

    static func printInfo(saveTo url: URL? = nil) -> NSPrintInfo {
        let info = (NSPrintInfo.shared.copy() as? NSPrintInfo) ?? NSPrintInfo()
        info.topMargin = margin
        info.bottomMargin = margin
        info.leftMargin = margin
        info.rightMargin = margin
        info.horizontalPagination = .clip
        info.verticalPagination = .automatic
        info.isVerticallyCentered = false
        info.isHorizontallyCentered = false
        info.dictionary()[NSPrintInfo.AttributeKey.headerAndFooter] = true
        if let url {
            info.jobDisposition = .save
            info.dictionary()[NSPrintInfo.AttributeKey.jobSavingURL] = url
        }
        return info
    }

    static func view(for p: PrintableDocument, info: NSPrintInfo) -> PrintTextView {
        let width = info.paperSize.width - info.leftMargin - info.rightMargin
        let tv = PrintTextView(frame: NSRect(x: 0, y: 0, width: width, height: 100))
        tv.documentTitle = p.title
        tv.isEditable = false
        tv.drawsBackground = false
        tv.textContainerInset = .zero
        tv.textContainer?.lineFragmentPadding = 0
        tv.textContainer?.widthTracksTextView = true
        tv.isVerticallyResizable = true
        tv.textStorage?.setAttributedString(render(p))
        tv.layoutManager?.ensureLayout(for: tv.textContainer!)
        let h = tv.layoutManager?.usedRect(for: tv.textContainer!).height ?? 100
        tv.setFrameSize(NSSize(width: width, height: ceil(h) + 4))
        return tv
    }

    /// Writes the page as a PDF without any panel. Returns the number of pages, or an error.
    static func writePDF(_ app: AppModel, _ id: String, to url: URL) -> Result<Int, PrintFailure> {
        guard let p = app.workspace.printable(document: id) else { return .failure(PrintFailure(message: "no page")) }
        let r = writePDF(p, to: url)
        if case .success = r { DocumentCollabUI.shared.lastPDF = url }
        return r
    }

    /// Writes any printable layout (a page, an issue) as a PDF without a panel.
    static func writePDF(_ p: PrintableDocument, to url: URL) -> Result<Int, PrintFailure> {
        let info = printInfo(saveTo: url)
        let tv = view(for: p, info: info)
        let op = NSPrintOperation(view: tv, printInfo: info)
        op.showsPrintPanel = false
        op.showsProgressPanel = false
        try? FileManager.default.removeItem(at: url)
        guard op.run() else { return .failure(PrintFailure(message: "printing failed")) }
        let pages = CGPDFDocument(url as CFURL)?.numberOfPages ?? 0
        return pages > 0 ? .success(pages) : .failure(PrintFailure(message: "no PDF written"))
    }

    /// The page menu's "Print…": the system print panel, as a sheet on the window.
    static func print(_ app: AppModel, _ id: String) {
        guard let p = app.workspace.printable(document: id) else { return }
        print(p)
    }

    /// The system print panel for any printable layout; "Save as PDF" is in the panel.
    static func print(_ p: PrintableDocument) {
        let info = printInfo()
        let op = NSPrintOperation(view: view(for: p, info: info), printInfo: info)
        op.jobTitle = p.title
        if let window = NSApp.keyWindow ?? NSApp.mainWindow {
            op.runModal(for: window, delegate: nil, didRun: nil, contextInfo: nil)
        } else {
            op.run()
        }
    }

    /// The page menu's "Export as PDF…": asks where, then writes it.
    static func exportPDF(_ app: AppModel, _ id: String) {
        guard let d = app.workspace.documents[id] else { return }
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.pdf]
        panel.nameFieldStringValue = d.title + ".pdf"
        let done: (NSApplication.ModalResponse) -> Void = { r in
            guard r == .OK, let url = panel.url else { return }
            _ = writePDF(app, id, to: url)
        }
        if let window = NSApp.keyWindow ?? NSApp.mainWindow { panel.beginSheetModal(for: window, completionHandler: done) } else { panel.begin(completionHandler: done) }
    }

    // MARK: Drawing the layout

    static let text = NSColor(white: 0.1, alpha: 1)
    static let muted = NSColor(white: 0.42, alpha: 1)
    static let rule = NSColor(white: 0.82, alpha: 1)

    static func font(_ size: CGFloat, _ weight: NSFont.Weight = .regular) -> NSFont { .systemFont(ofSize: size, weight: weight) }

    static func para(spacingBefore: CGFloat = 0, after: CGFloat = 6, indent: CGFloat = 0, line: CGFloat = 1.25) -> NSMutableParagraphStyle {
        let p = NSMutableParagraphStyle()
        p.paragraphSpacingBefore = spacingBefore
        p.paragraphSpacing = after
        p.firstLineHeadIndent = indent
        p.headIndent = indent
        p.lineHeightMultiple = line
        return p
    }

    /// Inline Markdown (bold, italic, code, links) in a run of text.
    static func inline(_ s: String, size: CGFloat, color: NSColor = text, weight: NSFont.Weight = .regular, italic: Bool = false) -> NSMutableAttributedString {
        let out = NSMutableAttributedString()
        let parsed = (try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
        for run in parsed.runs {
            let str = String(parsed[run.range].characters)
            var f = font(size, weight)
            let intent = run.inlinePresentationIntent ?? []
            if intent.contains(.stronglyEmphasized) { f = font(size, .semibold) }
            if intent.contains(.code) { f = .monospacedSystemFont(ofSize: size * 0.9, weight: .regular) }
            if intent.contains(.emphasized) || italic { f = NSFontManager.shared.convert(f, toHaveTrait: .italicFontMask) }
            var attrs: [NSAttributedString.Key: Any] = [.font: f, .foregroundColor: color]
            if let link = run.link {
                attrs[.foregroundColor] = NSColor(calibratedRed: 0.27, green: 0.33, blue: 0.85, alpha: 1)
                attrs[.underlineStyle] = NSUnderlineStyle.single.rawValue
                attrs[.link] = link
            }
            if intent.contains(.strikethrough) { attrs[.strikethroughStyle] = NSUnderlineStyle.single.rawValue }
            out.append(NSAttributedString(string: str, attributes: attrs))
        }
        return out
    }

    static func render(_ p: PrintableDocument) -> NSAttributedString {
        let out = NSMutableAttributedString()
        // Each kept block gets its own value ("keep:3"), so neighbours never merge into one.
        var blockNumber = 0
        func next(_ kind: String) -> String { blockNumber += 1; return "\(kind):\(blockNumber)" }
        func add(_ s: NSAttributedString, _ style: NSParagraphStyle, keep: String? = nil) {
            let m = NSMutableAttributedString(attributedString: s)
            m.append(NSAttributedString(string: "\n"))
            m.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: m.length))
            if let keep { m.addAttribute(keepKey, value: keep.contains(":") ? keep : next(keep), range: NSRange(location: 0, length: m.length)) }
            out.append(m)
        }
        add(inline(p.title, size: 24, weight: .semibold), para(after: 4), keep: "heading")
        if !p.byline.isEmpty { add(inline(p.byline, size: 10, color: muted), para(after: 18)) }
        for block in p.blocks {
            switch block {
            case .heading(let level, let t):
                let size: CGFloat = level == 1 ? 19 : level == 2 ? 15.5 : 13
                add(inline(t, size: size, weight: .semibold), para(spacingBefore: level == 1 ? 14 : 10, after: 4), keep: "heading")
            case .paragraph(let t):
                add(inline(t, size: 11), para())
            case .bullet(let t, let depth):
                let style = para(after: 3, indent: 14 + CGFloat(depth) * 14)
                style.firstLineHeadIndent = CGFloat(depth) * 14
                style.tabStops = [NSTextTab(textAlignment: .left, location: 14 + CGFloat(depth) * 14)]
                let parts = t.split(separator: " ", maxSplits: 1).map(String.init)
                let line = NSMutableAttributedString(string: (parts.first ?? "") + "\t", attributes: [.font: font(11), .foregroundColor: muted])
                line.append(inline(parts.count > 1 ? parts[1] : "", size: 11))
                add(line, style)
            case .quote(let t):
                add(inline(t, size: 11, color: muted, italic: true), para(indent: 16), keep: "keep")
            case .code(let t):
                let block = NSTextBlock()
                block.backgroundColor = NSColor(white: 0.95, alpha: 1)
                block.setContentWidth(100, type: .percentageValueType)
                block.setWidth(8, type: .absoluteValueType, for: .padding)
                let style = para(after: 8, line: 1.1)
                style.textBlocks = [block]
                add(NSAttributedString(string: t, attributes: [.font: NSFont.monospacedSystemFont(ofSize: 9.5, weight: .regular), .foregroundColor: text]), style, keep: "keep")
            case .rule:
                add(NSAttributedString(string: "\u{00A0}", attributes: [.font: font(4), .strikethroughStyle: NSUnderlineStyle.single.rawValue, .strikethroughColor: rule]), para(after: 8))
            case .table(let header, let rows, let part, let parts):
                // A part's caption stays on the page with its table.
                let keep = next("keep")
                if parts > 1 {
                    let first = part == 1 ? "Wide table, part 1 of \(parts)" : "Table continued, part \(part) of \(parts) (first column repeated)"
                    add(inline(first, size: 9, color: muted, italic: true), para(spacingBefore: 4, after: 3), keep: keep)
                }
                out.append(table(header: header, rows: rows, keep: keep))
            }
        }
        if !p.endnotes.isEmpty {
            add(inline("Comments", size: 15.5, weight: .semibold), para(spacingBefore: 18, after: 6), keep: "heading")
            for n in p.endnotes {
                let line = NSMutableAttributedString(string: "\(n.number). ", attributes: [.font: font(10.5, .semibold), .foregroundColor: text])
                line.append(inline(n.author, size: 10.5, weight: .semibold))
                let date = DateFormatter.localizedString(from: n.date, dateStyle: .medium, timeStyle: .none)
                line.append(inline("  \(date)" + (n.resolved ? " · Resolved" : ""), size: 9.5, color: muted))
                if let q = n.quote, !q.isEmpty {
                    line.append(NSAttributedString(string: "\n"))
                    line.append(inline("“\(q)”", size: 10, color: muted, italic: true))
                }
                line.append(NSAttributedString(string: "\n"))
                line.append(inline(n.body, size: 10.5))
                for r in n.replies {
                    line.append(NSAttributedString(string: "\n"))
                    line.append(inline("↳ ", size: 10, color: muted))
                    line.append(inline(r.author + ": ", size: 10, weight: .semibold))
                    line.append(inline(r.body, size: 10))
                }
                add(line, para(after: 9, indent: 14), keep: "keep")
            }
        }
        return out
    }

    static func table(header: [String], rows: [[String]], keep: String) -> NSAttributedString {
        let out = NSMutableAttributedString()
        let t = NSTextTable()
        t.numberOfColumns = header.count
        t.layoutAlgorithm = .automaticLayoutAlgorithm
        t.collapsesBorders = true
        t.setContentWidth(100, type: .percentageValueType)
        for (r, row) in ([header] + rows).enumerated() {
            for (c, cell) in row.enumerated() {
                let b = NSTextTableBlock(table: t, startingRow: r, rowSpan: 1, startingColumn: c, columnSpan: 1)
                b.setBorderColor(rule)
                b.setWidth(0.5, type: .absoluteValueType, for: .border)
                b.setWidth(5, type: .absoluteValueType, for: .padding)
                if r == 0 { b.backgroundColor = NSColor(white: 0.95, alpha: 1) }
                let style = NSMutableParagraphStyle()
                style.textBlocks = [b]
                let s = inline(cell, size: 9.5, weight: r == 0 ? .semibold : .regular)
                s.append(NSAttributedString(string: "\n"))
                s.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: s.length))
                out.append(s)
            }
        }
        out.addAttribute(keepKey, value: keep, range: NSRange(location: 0, length: out.length))
        let gap = NSMutableAttributedString(string: "\n", attributes: [.font: font(6)])
        out.append(gap)
        return out
    }
}

/// Printing an issue (IMP-07): ⌘P or "Print issue…" lays the issue out with its activity, every
/// time absolute ("Dec 2, 2026 at 9:30 AM GMT+1") rather than "2 days ago", for audit-ready PDFs.
@MainActor
enum IssuePrinter {
    static func printable(_ app: AppModel, _ id: String) async -> PrintableDocument? {
        let history = (try? await app.sync.issueHistory(id)) ?? []
        return try? await app.sync.withDetails([.issue(id)]) { app.workspace.printable(issue: id, history: history) }
    }

    static func print(_ app: AppModel, _ id: String) {
        Task { if let p = await printable(app, id) { DocumentPrinter.print(p) } }
    }

    static func writePDF(_ app: AppModel, _ id: String, to url: URL) async -> Result<Int, PrintFailure> {
        guard let p = await printable(app, id) else { return .failure(PrintFailure(message: "no issue")) }
        return DocumentPrinter.writePDF(p, to: url)
    }
}

/// The printed page: moves page breaks above blocks that must stay whole.
final class PrintTextView: NSTextView {
    var documentTitle = ""

    override func adjustPageHeightNew(_ newBottom: UnsafeMutablePointer<CGFloat>, top oldTop: CGFloat, bottom oldBottom: CGFloat, limit bottomLimit: CGFloat) {
        super.adjustPageHeightNew(newBottom, top: oldTop, bottom: oldBottom, limit: bottomLimit)
        guard let lm = layoutManager, let tc = textContainer, let storage = textStorage else { return }
        let bottom = newBottom.pointee
        let pageHeight = oldBottom - oldTop
        var best = bottom
        storage.enumerateAttribute(DocumentPrinter.keepKey, in: NSRange(location: 0, length: storage.length)) { value, range, _ in
            guard let kind = value as? String else { return }
            let glyphs = lm.glyphRange(forCharacterRange: range, actualCharacterRange: nil)
            let rect = lm.boundingRect(forGlyphRange: glyphs, in: tc).offsetBy(dx: 0, dy: textContainerOrigin.y)
            guard rect.minY > oldTop + 1, rect.minY < best else { return }
            if kind.hasPrefix("keep"), rect.maxY > bottom, rect.height < pageHeight * 0.9 {
                best = rect.minY  // a block that would be cut: start it on the next page
            } else if kind.hasPrefix("heading"), rect.maxY > bottom - 48 {
                best = rect.minY  // a heading with no room for what follows it
            }
        }
        newBottom.pointee = best
    }

    override var pageFooter: NSAttributedString {
        let n = NSPrintOperation.current?.currentPage ?? 1
        let style = NSMutableParagraphStyle()
        style.alignment = .center
        return NSAttributedString(string: "\(documentTitle) · \(n)", attributes: [.font: NSFont.systemFont(ofSize: 8.5), .foregroundColor: NSColor(white: 0.5, alpha: 1), .paragraphStyle: style])
    }

    override var pageHeader: NSAttributedString { NSAttributedString() }
}
