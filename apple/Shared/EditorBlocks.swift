import Foundation
import TangentKit
#if os(macOS)
import AppKit
import AVKit
#else
import UIKit
#endif

/// How the editor shows the blocks of `MarkdownBlocks` (TangentKit): tables drawn as a grid,
/// collapsible sections with a disclosure chevron, callouts as tinted boxes with an icon,
/// highlights, date chips, issue and project mention chips, clickable video time codes, and
/// room below Mermaid diagrams and link previews for the views that draw them. Runs after
/// `MarkdownStyler` has styled the plain Markdown, so it has the last word.
@MainActor
enum BlockStyler {
    /// Colours callouts offer, by name (`MarkdownBlocks.calloutColors`); any `#rrggbb` works too.
    static func color(_ name: String) -> PlatformColor {
        let named: [String: UInt32] = ["gray": 0x8A8F98, "blue": 0x4C7EF3, "teal": 0x1FA6B8, "green": 0x3FA66B, "yellow": 0xE0A419,
                                       "orange": 0xEB7A2F, "red": 0xE5484D, "pink": 0xE04F9A, "purple": 0x8B5CF6]
        if let hex = named[name] { return PlatformColor(hex: hex) }
        if name.hasPrefix("#") { return PlatformColor(hexString: name) }
        return PlatformColor(hex: 0x8A8F98)
    }

    static let toggleIndent: CGFloat = 20
    static let calloutIndent: CGFloat = 34
    static let cardHeight: CGFloat = 64

    static func apply(_ s: NSMutableAttributedString, style: MarkdownStyler.Style, para: NSParagraphStyle) {
        let text = s.string
        let ns = text as NSString
        guard ns.length > 0 else { return }
        let base = Typeface.platform(style.size)

        // Highlight: `<mark>…</mark>`, tags faint like `<u>`.
        each(#"<mark>(?=\S)(.+?)(?<=\S)</mark>"#, ns) { m in
            s.addAttribute(.backgroundColor, value: PlatformColor(hex: 0xF5C542, alpha: 0.38), range: m.range(at: 1))
            for r in [NSRange(location: m.range.location, length: 6), NSRange(location: NSMaxRange(m.range) - 7, length: 7)] {
                s.addAttributes([.foregroundColor: style.faint, .font: Typeface.platform(style.size - 4)], range: r)
            }
        }

        // Chips: dates, issue / project mentions and page references read as their label on a
        // soft tint (`MarkdownBlocks.chipLinks`; people mentions stay plain "@Name").
        for chip in MarkdownBlocks.chipLinks(in: text) where chip.kind != .person {
            let label = chip.label
            let isDate = chip.kind == .date
            s.addAttributes([.backgroundColor: isDate ? style.codeBackground : style.accent.withAlphaComponent(0.1),
                             .foregroundColor: isDate ? style.text : style.accent, .font: Typeface.platform(style.size - 0.5, .medium)], range: label)
            if let u = URL(string: chip.url) { s.addAttribute(.link, value: u, range: label) }
            for r in chip.hidden { hide(s, r) }
        }

        #if os(macOS)
        // Issue, project and page mentions show what they are called now: the
        // label stored in the Markdown stays in the text but takes no room, except its first
        // character, which keeps room for the live chip `BlockDecor` draws there. Unknown or
        // trashed objects keep the stored label (the chip above).
        for chip in MarkdownBlocks.mentionChips(in: text) where chip.label.length > 0 {
            guard let info = EditorBlockHooks.mentionChip(chip, text) else { continue }
            let font = Typeface.platform(style.size - 0.5, .medium)
            var drawn = info
            drawn.width = MentionChipInfo.width(of: info, font: font)
            let first = NSRange(location: chip.label.location, length: 1)
            s.removeAttribute(.backgroundColor, range: chip.label)
            s.addAttributes([.font: Typeface.platform(0.01), .foregroundColor: PlatformColor.clear, .kern: -0.01], range: chip.label)
            s.addAttributes([.kern: drawn.width, .mentionChip: drawn], range: first)
            if let u = URL(string: chip.url) { s.addAttribute(.link, value: u, range: chip.label) }
            for r in chip.hidden { hide(s, r) }
        }
        #endif

        // Pull request mentions read as chips too; a plain link to its own address shows once.
        each(#"\[([^\]\n]+)\]\(((?:https?://|/api/files/)[^)\s]+)\)"#, ns) { m in
            let label = ns.substring(with: m.range(at: 1)), url = ns.substring(with: m.range(at: 2))
            let isPR = (label.hasPrefix("#") && url.contains("/pull/")) || ((label.hasPrefix("!") || label.hasPrefix("#")) && url.contains("/merge_requests/"))
            let isTime = MarkdownBlocks.startTime(of: url) != nil && label.range(of: #"^\d{1,2}(:\d{2}){1,2}$"#, options: .regularExpression) != nil
            guard isPR || isTime || label == url else { return }
            // A live pull request chip draws its own tint (`BlockDecor`).
            if isPR, s.attribute(.mentionChip, at: m.range(at: 1).location, effectiveRange: nil) == nil {
                s.addAttributes([.backgroundColor: style.accent.withAlphaComponent(0.1), .font: Typeface.platform(style.size - 0.5, .medium)], range: m.range(at: 1))
            }
            hide(s, NSRange(location: m.range.location, length: 1))
            hide(s, NSRange(location: NSMaxRange(m.range(at: 1)), length: NSMaxRange(m.range) - NSMaxRange(m.range(at: 1))))
        }

        // Video time codes seek the video above them (only where there is one).
        if MediaEmbed.find(in: text).contains(where: { $0.kind == .video }) {
            for t in MarkdownBlocks.timeCodes(in: text) {
                s.addAttributes([.link: URL(string: "tangent://seek/\(t.seconds)")!, .foregroundColor: style.accent], range: t.range)
            }
        }

        // Tables: monospaced rows on a drawn grid (`BlockDecor`); pipes and the delimiter vanish.
        for t in MarkdownBlocks.tables(in: text) {
            let rowFont = PlatformFont.monospacedSystemFont(ofSize: style.size - 1.5, weight: .regular)
            let headFont = PlatformFont.monospacedSystemFont(ofSize: style.size - 1.5, weight: .semibold)
            let rowH = ceil(style.size * 2.15)
            let natural = rowFont.ascender - rowFont.descender
            for (i, line) in t.rowLines.enumerated() {
                let p = NSMutableParagraphStyle()
                p.minimumLineHeight = rowH
                p.maximumLineHeight = rowH
                p.paragraphSpacing = i == t.rowLines.count - 1 ? 10 : 0
                p.paragraphSpacingBefore = i == 0 ? 6 : 0
                p.firstLineHeadIndent = 4
                p.headIndent = 4
                let full = NSRange(location: line.location, length: min(line.length + 1, ns.length - line.location))
                s.removeAttribute(.backgroundColor, range: line)
                s.addAttributes([.font: i == 0 ? headFont : rowFont, .foregroundColor: style.text, .paragraphStyle: p,
                                 .baselineOffset: (rowH - natural) / 2 - 2], range: full)
                for (k, span) in t.spans[i].enumerated() where k > 0 || span.location > line.location {
                    let pipe = NSRange(location: span.location - 1, length: 1)
                    if pipe.location >= line.location { s.addAttribute(.foregroundColor, value: PlatformColor.clear, range: pipe) }
                }
                if let last = t.spans[i].last, NSMaxRange(last) < NSMaxRange(line) {
                    s.addAttribute(.foregroundColor, value: PlatformColor.clear, range: NSRange(location: NSMaxRange(last), length: 1))
                }
            }
            collapse(s, t.delimiter, ns, height: 0.5)
            // Emphasis inside cells: bold reads bold in the monospaced face, markers stay faint.
            each(#"(\*\*|__)(?=\S)(.+?)(?<=\S)\1"#, ns) { m in
                guard NSIntersectionRange(m.range, t.range).length == m.range.length else { return }
                s.addAttribute(.font, value: headFont, range: m.range(at: 2))
                for r in [NSRange(location: m.range.location, length: 2), NSRange(location: NSMaxRange(m.range) - 2, length: 2)] { s.addAttribute(.foregroundColor, value: style.faint, range: r) }
            }
            each(#"(~~|`|(?<![*\w])\*(?!\*))"#, ns) { m in
                guard NSIntersectionRange(m.range, t.range).length == m.range.length else { return }
                s.addAttribute(.foregroundColor, value: style.faint, range: m.range)
            }
        }

        // Collapsible sections.
        for (n, t) in MarkdownBlocks.toggles(in: text).enumerated() {
            let open = style.toggleOverrides[n] ?? t.isOpen
            let head = para.mutableCopy() as! NSMutableParagraphStyle
            head.firstLineHeadIndent = toggleIndent
            head.headIndent = toggleIndent
            head.paragraphSpacingBefore = 4
            s.addAttribute(.paragraphStyle, value: head, range: t.head)
            hide(s, NSRange(location: t.head.location, length: t.title.location - t.head.location))
            hide(s, NSRange(location: NSMaxRange(t.title), length: NSMaxRange(t.head) - NSMaxRange(t.title)))
            s.addAttributes([.font: Typeface.platform(style.size, .semibold), .foregroundColor: style.text], range: t.title)
            if let close = t.close { collapse(s, close, ns, height: 0.5) }
            // The blank lines GitHub needs around the body take little room.
            let bodyLines = t.body.length > 0 ? ns.substring(with: t.body).components(separatedBy: "\n") : []
            if open, bodyLines.count > 1 {
                if bodyLines.first?.trimmingCharacters(in: .whitespaces).isEmpty == true { collapse(s, NSRange(location: t.body.location, length: 0), ns, height: 2) }
                if bodyLines.last?.trimmingCharacters(in: .whitespaces).isEmpty == true {
                    let lastStart = NSMaxRange(t.body) - (bodyLines.last! as NSString).length
                    collapse(s, NSRange(location: lastStart, length: (bodyLines.last! as NSString).length), ns, height: 2)
                }
            }
            if open {
                s.enumerateAttribute(.paragraphStyle, in: t.body) { value, r, _ in
                    let p = ((value as? NSParagraphStyle) ?? para).mutableCopy() as! NSMutableParagraphStyle
                    p.firstLineHeadIndent += toggleIndent
                    p.headIndent += toggleIndent
                    s.addAttribute(.paragraphStyle, value: p, range: r)
                }
            } else if t.body.length > 0 {
                collapse(s, t.body, ns, height: 0.01)
            }
        }

        // Callouts: the marker line and style comment vanish; the quoted lines sit in a tinted box.
        // Blank lines between two callouts in a row take no room (`MarkdownBlocks.calloutGaps`).
        let gaps = MarkdownBlocks.calloutGaps(in: text)
        for blank in gaps.blankLines { collapse(s, blank, ns, height: 0.01) }
        let callouts = MarkdownBlocks.callouts(in: text)
        for (n, c) in callouts.enumerated() {
            // Followed by another callout: a small gap, like between two paragraphs. (The box
            // drawing relies on the 12 points before a callout's first line, so the space after
            // the first one shrinks instead.)
            let precedes = n + 1 < callouts.count && gaps.following.contains(callouts[n + 1].range.location)
            if let meta = c.meta { collapse(s, meta, ns, height: 0.01) }
            collapse(s, c.marker, ns, height: 0.01)
            for (i, line) in c.body.enumerated() {
                let p = para.mutableCopy() as! NSMutableParagraphStyle
                p.firstLineHeadIndent = calloutIndent
                p.headIndent = calloutIndent
                p.tailIndent = -12
                p.paragraphSpacing = i == c.body.count - 1 ? (precedes ? 12 : 16) : 2
                p.paragraphSpacingBefore = i == 0 ? 12 : 0
                let full = NSRange(location: line.location, length: min(line.length + 1, ns.length - line.location))
                s.addAttribute(.paragraphStyle, value: p, range: full)
                s.addAttribute(.foregroundColor, value: style.text, range: line)
                let marker = (ns.substring(with: line).hasPrefix("> ") ? 2 : 1)
                hide(s, NSRange(location: line.location, length: min(marker, line.length)))
            }
        }

        #if os(macOS)
        // Code blocks sit on one rounded panel (`BlockDecor`) instead of a tint per line.
        for f in MarkdownBlocks.fences(in: text) {
            let end = f.close.map(NSMaxRange) ?? ns.length
            s.removeAttribute(.backgroundColor, range: NSRange(location: f.open.location, length: end - f.open.location))
        }
        // Room under link previews and diagrams for the views drawn there (`BlockEmbeds`).
        for e in MarkdownBlocks.linkEmbeds(in: text) {
            let p = ((s.attribute(.paragraphStyle, at: e.line.location, effectiveRange: nil) as? NSParagraphStyle) ?? para).mutableCopy() as! NSMutableParagraphStyle
            // A Figma or Doop snapshot or a video takes a media area; other previews (and a
            // private Doop canvas) a card (RichEmbeds.swift).
            p.paragraphSpacing = (RichEmbedLayout.drawsMedia(e) ? RichEmbedLayout.height(style.width) : cardHeight) + 14
            s.addAttributes([.paragraphStyle: p, .font: Typeface.platform(style.size - 2.5), .foregroundColor: style.faint], range: e.line)
        }
        // A diagram shows without its source until the caret goes into the block (a click on the
        // diagram puts it there): the hidden lines take no room and the diagram sits in their place.
        let hidden = style.hiddenMermaid(in: text)
        for d in BlockEmbeds.diagrams(in: text, width: style.width) {
            let p = para.mutableCopy() as! NSMutableParagraphStyle
            if hidden.contains(d.open) {
                collapse(s, NSRange(location: d.open, length: NSMaxRange(d.close) - d.open), ns, height: 0.5)
                p.minimumLineHeight = 0.5
                p.maximumLineHeight = 0.5
                p.lineSpacing = 0
                p.paragraphSpacingBefore = 4
            }
            p.paragraphSpacing = d.size.height + 16
            s.addAttribute(.paragraphStyle, value: p, range: d.close)
        }
        #endif
        _ = base
    }

    /// Text that takes no room: the syntax around a chip or a section title.
    static func hide(_ s: NSMutableAttributedString, _ r: NSRange) {
        guard r.length > 0, NSMaxRange(r) <= s.length else { return }
        s.addAttributes([.font: Typeface.platform(0.01), .foregroundColor: PlatformColor.clear, .kern: -0.01], range: r)
        s.removeAttribute(.link, range: r)
        s.removeAttribute(.backgroundColor, range: r)
    }

    /// Whole lines that take (almost) no height: a closed section's body, a table's delimiter.
    static func collapse(_ s: NSMutableAttributedString, _ r: NSRange, _ ns: NSString, height: CGFloat) {
        let full = NSRange(location: r.location, length: min(r.length + 1, ns.length - r.location))
        guard full.length > 0 else { return }
        let p = NSMutableParagraphStyle()
        p.minimumLineHeight = height
        p.maximumLineHeight = height
        p.lineSpacing = 0
        p.paragraphSpacing = 0
        p.paragraphSpacingBefore = 0
        hide(s, full)
        s.addAttribute(.paragraphStyle, value: p, range: full)
    }

    private static var cache: [String: NSRegularExpression] = [:]

    static func each(_ pattern: String, _ text: NSString, _ body: (NSTextCheckingResult) -> Void) {
        let re: NSRegularExpression
        if let c = cache[pattern] { re = c } else { re = try! NSRegularExpression(pattern: pattern); cache[pattern] = re }
        for m in re.matches(in: text as String, range: NSRange(location: 0, length: text.length)) { body(m) }
    }
}

// MARK: - Diagrams and link previews

@MainActor
enum BlockEmbeds {
    struct Diagram {
        var open: Int; var close: NSRange; var source: String; var layout: Mermaid.Layout; var scale: CGFloat; var size: CGSize
        #if os(macOS)
        /// Mermaid's drawing (`MermaidRenderer`), nil while it is being made; until then the
        /// built-in layout stands in for flowcharts and sequence diagrams.
        var rendered: MermaidRenderer.Result?
        #endif
    }

    private static var layouts: [String: Mermaid.Layout] = [:]

    static let labelFont = Typeface.platform(12.5)

    static func measure(_ s: String) -> CGSize {
        (s as NSString).size(withAttributes: [.font: labelFont])
    }

    /// Closed ```mermaid blocks, scaled down to the text width: Mermaid's drawing once it is
    /// made (every diagram type), else the built-in layout (flowcharts and sequence diagrams).
    static func diagrams(in text: String, width: CGFloat) -> [Diagram] {
        let ns = text as NSString
        return MarkdownBlocks.fences(in: text).compactMap { f in
            guard f.language == "mermaid", let close = f.close else { return nil }
            let src = ns.substring(with: f.body)
            let layout = layouts[src] ?? Mermaid.layout(Mermaid.parse(src), measure: measure)
            layouts[src] = layout
            var natural = layout.size
            #if os(macOS)
            let rendered = MermaidRenderer.shared.result(src, dark: MermaidRenderer.isDark)
            switch rendered {
            case .image(let r)?: natural = r.size
            case .failure?: natural = CGSize(width: min(max(60, width), 520), height: 44)
            case nil where layout.unsupported != nil: natural = CGSize(width: 240, height: 36)
            case nil: break
            }
            #endif
            let scale = min(1, max(60, width) / max(1, natural.width))
            var d = Diagram(open: f.open.location, close: close, source: src, layout: layout, scale: scale,
                            size: CGSize(width: ceil(natural.width * scale), height: ceil(natural.height * scale)))
            #if os(macOS)
            d.rendered = rendered
            #endif
            return d
        }
    }

    #if os(macOS)
    /// Places diagram and preview views below their lines; returns the lowest edge.
    static func layout(in tv: MarkdownNSTextView, views: inout [String: NSView]) -> CGFloat {
        guard let lm = tv.layoutManager, let tc = tv.textContainer else { return 0 }
        let text = tv.string
        let ns = text as NSString
        guard ns.length > 0 else {
            for v in views.values { v.removeFromSuperview() }
            views = [:]
            return 0
        }
        let origin = tv.textContainerOrigin
        var live = Set<String>(), bottom: CGFloat = 0
        func below(_ r: NSRange) -> CGFloat {
            let glyph = lm.glyphIndexForCharacter(at: min(ns.length - 1, max(r.location, NSMaxRange(r) - 1)))
            return origin.y + lm.lineFragmentUsedRect(forGlyphAt: glyph, effectiveRange: nil).maxY + 6
        }
        for (i, d) in diagrams(in: text, width: tc.size.width).enumerated() {
            let key = "diagram#\(i)"
            live.insert(key)
            let v = (views[key] as? DiagramView) ?? DiagramView()
            views[key] = v
            if v.superview !== tv { tv.addSubview(v) }
            v.layout = d.layout
            v.scale = d.scale
            v.fenceOpen = d.open
            v.rendered = d.rendered
            v.source = d.source
            if d.rendered == nil { MermaidRenderer.shared.wait(tv) }
            v.frame = CGRect(x: origin.x, y: below(d.close), width: d.size.width, height: d.size.height)
            v.needsDisplay = true
            bottom = max(bottom, v.frame.maxY)
        }
        for (i, e) in MarkdownBlocks.linkEmbeds(in: text).enumerated() where RichEmbedLayout.drawsMedia(e) {
            let key = "rich#\(i)"
            live.insert(key)
            let v = (views[key] as? RichEmbedView) ?? RichEmbedView()
            views[key] = v
            if v.superview !== tv { tv.addSubview(v) }
            v.embed = e
            v.frame = CGRect(x: origin.x, y: below(e.line), width: RichEmbedLayout.width(tc.size.width), height: RichEmbedLayout.height(tc.size.width))
            v.needsDisplay = true
            bottom = max(bottom, v.frame.maxY)
        }
        for (i, e) in MarkdownBlocks.linkEmbeds(in: text).enumerated() where !RichEmbedLayout.drawsMedia(e) {
            let key = "card#\(i)"
            live.insert(key)
            let v = (views[key] as? LinkCardView) ?? LinkCardView()
            views[key] = v
            if v.superview !== tv { tv.addSubview(v) }
            v.embed = e
            v.frame = CGRect(x: origin.x, y: below(e.line), width: min(tc.size.width, 460), height: BlockStyler.cardHeight)
            v.needsDisplay = true
            bottom = max(bottom, v.frame.maxY)
        }
        for (key, v) in views where !live.contains(key) { v.removeFromSuperview(); views[key] = nil }
        return bottom
    }
    #endif
}

#if os(macOS)
/// Draws a Mermaid diagram: Mermaid's own drawing, or its error, or (while that is made) the
/// built-in layout.
final class DiagramView: NSView {
    var layout: Mermaid.Layout?
    var rendered: MermaidRenderer.Result?
    var source = ""
    var scale: CGFloat = 1
    /// Where its ```mermaid block starts in the text.
    var fenceOpen = 0
    override var isFlipped: Bool { true }

    /// A click shows the source for editing (the caret goes to its start).
    override func mouseDown(with event: NSEvent) {
        guard let tv = superview as? MarkdownNSTextView, tv.revealMermaid(at: fenceOpen) else { return super.mouseDown(with: event) }
    }
    override func resetCursorRects() {
        if (superview as? NSTextView)?.isEditable == true { addCursorRect(bounds, cursor: .pointingHand) }
    }

    /// Light and dark diagrams are drawn apart: a change of appearance restyles the editor,
    /// which asks for the other drawing.
    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        guard let tv = superview as? MarkdownNSTextView else { return }
        DispatchQueue.main.async {
            tv.restyle()
            tv.controller?.mediaVersion += 1
        }
    }

    /// What automation reads back: who drew it, its type and size.
    var summary: String {
        let type = Mermaid.diagramType(source) ?? "unknown"
        switch rendered {
        case .image(let r)?: return "mermaid type=\(type) \(Int(r.size.width))x\(Int(r.size.height))"
        case .failure(let m)?: return "error type=\(type): \(m)"
        case nil: return "pending type=\(type) built-in boxes=\(layout?.boxes.count ?? 0) lines=\(layout?.lines.count ?? 0)"
        }
    }

    override func draw(_ dirtyRect: NSRect) {
        switch rendered {
        case .image(let r)?:
            r.image.draw(in: bounds, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: [.interpolation: NSImageInterpolation.high.rawValue])
            setAccessibilityLabel("\(Mermaid.diagramType(source) ?? "Mermaid") diagram")
            return
        case .failure(let message)?:
            let box = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 6, yRadius: 6)
            Tokens.panelRaised.setFill(); box.fill()
            Tokens.border.setStroke(); box.stroke()
            let text = "Diagram error · \(message)"
            (text as NSString).draw(with: bounds.insetBy(dx: 10, dy: 7), options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine],
                                    attributes: [.font: Typeface.platform(12), .foregroundColor: PlatformColor(hex: 0xD9534F)])
            return
        case nil: break
        }
        guard let layout, let ctx = NSGraphicsContext.current?.cgContext else { return }
        ctx.saveGState()
        ctx.scaleBy(x: scale, y: scale)
        let stroke = Tokens.text3, fill = Tokens.panelRaised
        if layout.unsupported != nil {
            ("Drawing diagram…" as NSString).draw(at: CGPoint(x: 0, y: 8), withAttributes: [.font: Typeface.platform(12), .foregroundColor: Tokens.text3])
            ctx.restoreGState()
            return
        }
        for line in layout.lines {
            let path = NSBezierPath()
            path.lineWidth = line.thick ? 2.4 : 1.2
            if line.dashed { path.setLineDash([4, 3], count: 2, phase: 0) }
            for (i, p) in line.points.enumerated() { if i == 0 { path.move(to: p) } else { path.line(to: p) } }
            stroke.setStroke()
            path.stroke()
            if line.arrow, line.points.count >= 2 {
                let a = line.points[line.points.count - 2], b = line.points[line.points.count - 1]
                let angle = atan2(b.y - a.y, b.x - a.x)
                let head = NSBezierPath()
                head.move(to: b)
                head.line(to: CGPoint(x: b.x - 8 * cos(angle - 0.45), y: b.y - 8 * sin(angle - 0.45)))
                head.line(to: CGPoint(x: b.x - 8 * cos(angle + 0.45), y: b.y - 8 * sin(angle + 0.45)))
                head.close()
                stroke.setFill()
                head.fill()
            }
            if let label = line.label, !label.isEmpty {
                let size = BlockEmbeds.measure(label)
                let r = CGRect(x: line.labelAt.x - size.width / 2 - 4, y: line.labelAt.y - size.height / 2 - 1, width: size.width + 8, height: size.height + 2)
                Tokens.panel.setFill()
                NSBezierPath(roundedRect: r, xRadius: 3, yRadius: 3).fill()
                (label as NSString).draw(at: CGPoint(x: r.minX + 4, y: r.minY + 1), withAttributes: [.font: BlockEmbeds.labelFont, .foregroundColor: Tokens.text2])
            }
        }
        for box in layout.boxes {
            let r = box.rect
            let path: NSBezierPath
            switch box.shape {
            case .rect: path = NSBezierPath(roundedRect: r, xRadius: 4, yRadius: 4)
            case .round: path = NSBezierPath(roundedRect: r, xRadius: 10, yRadius: 10)
            case .stadium: path = NSBezierPath(roundedRect: r, xRadius: r.height / 2, yRadius: r.height / 2)
            case .circle: path = NSBezierPath(ovalIn: r)
            case .diamond:
                path = NSBezierPath()
                path.move(to: CGPoint(x: r.midX, y: r.minY)); path.line(to: CGPoint(x: r.maxX, y: r.midY))
                path.line(to: CGPoint(x: r.midX, y: r.maxY)); path.line(to: CGPoint(x: r.minX, y: r.midY)); path.close()
            }
            (box.tinted ? Tokens.hover : fill).setFill()
            path.fill()
            Tokens.borderStrong.setStroke()
            path.lineWidth = 1
            path.stroke()
            let size = BlockEmbeds.measure(box.label)
            (box.label as NSString).draw(at: CGPoint(x: r.midX - size.width / 2, y: r.midY - size.height / 2),
                                         withAttributes: [.font: BlockEmbeds.labelFont, .foregroundColor: Tokens.text])
        }
        ctx.restoreGState()
    }
}

/// A link with no preview image (a private Doop canvas, Google document or repository): the
/// service's mark, the title the server found (else one saved with the link, else a name made
/// from the address) and where it lives. Drawing never fetches anything from the vendor
/// (EDIT-17). A click opens it.
final class LinkCardView: NSView {
    var embed: MarkdownBlocks.LinkEmbed?
    override var isFlipped: Bool { true }

    var title: String {
        guard let e = embed else { return "" }
        return e.title ?? RichEmbedCache.shared.embeds[e.url]?.title ?? LinkPreview.displayTitle(e)
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let e = embed else { return }
        let r = bounds.insetBy(dx: 0.5, dy: 0.5)
        let box = NSBezierPath(roundedRect: r, xRadius: 8, yRadius: 8)
        Tokens.panelRaised.setFill(); box.fill()
        Tokens.border.setStroke(); box.lineWidth = 1; box.stroke()
        let tile = CGRect(x: 12, y: (bounds.height - 36) / 2, width: 36, height: 36)
        Tokens.hover.setFill()
        NSBezierPath(roundedRect: tile, xRadius: 7, yRadius: 7).fill()
        if let img = NSImage(systemSymbolName: LinkPreviews.symbol(e.provider), accessibilityDescription: e.provider.title)?
            .withSymbolConfiguration(.init(pointSize: 15, weight: .medium)) {
            let tinted = img.copy() as! NSImage
            tinted.lockFocus(); Tokens.text2.set(); CGRect(origin: .zero, size: tinted.size).fill(using: .sourceAtop); tinted.unlockFocus()
            tinted.draw(in: CGRect(x: tile.midX - tinted.size.width / 2, y: tile.midY - tinted.size.height / 2, width: tinted.size.width, height: tinted.size.height))
        }
        let title = self.title
        let titleAttrs: [NSAttributedString.Key: Any] = [.font: Typeface.platform(13, .medium), .foregroundColor: Tokens.text]
        let sub = "\(e.provider.title) · \(URL(string: e.url)?.host?.replacingOccurrences(of: "www.", with: "") ?? "")"
        let w = bounds.width - 60 - 12
        (title as NSString).draw(with: CGRect(x: 60, y: 14, width: w, height: 18), options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine], attributes: titleAttrs)
        (sub as NSString).draw(with: CGRect(x: 60, y: 34, width: w, height: 16), options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine],
                               attributes: [.font: Typeface.platform(12), .foregroundColor: Tokens.text3])
    }

    override func mouseDown(with event: NSEvent) {
        if let s = embed?.url, let u = URL(string: s) { NSWorkspace.shared.open(u) }
    }

    override func resetCursorRects() { addCursorRect(bounds, cursor: .pointingHand) }
}
#endif

/// Link preview helpers. Every preview comes from the server's snapshot (`RichEmbedCache`,
/// server/src/embeds.rs); the app never contacts the linked site to draw one (EDIT-17).
@MainActor
enum LinkPreviews {

    static func symbol(_ p: MarkdownBlocks.EmbedProvider) -> String {
        switch p {
        case .youtube, .vimeo, .loom: "play.rectangle"
        case .figma: "pencil.and.outline"
        case .github: "chevron.left.forwardslash.chevron.right"
        case .googleDocs: "doc.text"
        case .miro: "rectangle.3.group"
        case .codepen: "curlybraces"
        case .descript, .tella: "play.rectangle"
        case .doop: "paintpalette"
        }
    }
}

/// A mention chip drawn with its live title (`BlockStyler`, `BlockDecor`).
struct MentionChipInfo {
    var display: Workspace.MentionDisplay
    /// The issue's status, for its icon.
    var state: WorkflowState?
    /// A project's or page's colour and emoji icon, if set.
    var color: String?
    var emoji: String?
    /// The room the chip takes, set by the styler.
    var width: CGFloat = 0

    static let padding: CGFloat = 4, icon: CGFloat = 13, gap: CGFloat = 4

    static func width(of info: MentionChipInfo, font: PlatformFont) -> CGFloat {
        let text = (info.display.text as NSString).size(withAttributes: [.font: font]).width
        return ceil(padding + (info.display.icon == nil ? 0 : icon + gap) + text + padding + 1)
    }
}

extension NSAttributedString.Key {
    /// On the first character of a mention whose chip is drawn with its live title.
    static let mentionChip = NSAttributedString.Key("TangentMentionChip")
    /// On a `-`, `*` or `+` list marker of read-only text, drawn as a bullet (`BlockDecor`).
    static let readingBullet = NSAttributedString.Key("TangentReadingBullet")
}

#if os(macOS)
// MARK: - Drawing under the text

/// Grid lines for tables, the tinted box and icon of callouts, and the chevrons of
/// collapsible sections, drawn by the text view under its text.
@MainActor
enum BlockDecor {
    static func draw(in tv: MarkdownNSTextView) {
        guard let lm = tv.layoutManager, let tc = tv.textContainer else { return }
        let text = tv.string
        let ns = text as NSString
        guard ns.length > 0 else { return }
        let o = tv.textContainerOrigin
        func lineRect(_ r: NSRange) -> CGRect {
            let g = lm.glyphIndexForCharacter(at: min(ns.length - 1, r.location))
            return lm.lineFragmentRect(forGlyphAt: g, effectiveRange: nil).offsetBy(dx: o.x, dy: o.y)
        }
        func glyphRect(_ r: NSRange) -> CGRect {
            let g = lm.glyphRange(forCharacterRange: r, actualCharacterRange: nil)
            return lm.boundingRect(forGlyphRange: g, in: tc).offsetBy(dx: o.x, dy: o.y)
        }
        // Code blocks (a diagram whose source is hidden has no panel).
        let hidden = tv.style.hiddenMermaid(in: text)
        for f in MarkdownBlocks.fences(in: text) where !hidden.contains(f.open.location) {
            let top = lineRect(f.open), bottom = lineRect(f.close ?? NSRange(location: ns.length - 1, length: 0))
            let box = CGRect(x: o.x - 6, y: top.minY - 2, width: tc.size.width + 12, height: bottom.maxY - top.minY + 4)
            let path = NSBezierPath(roundedRect: box, xRadius: 6, yRadius: 6)
            Tokens.hover.setFill(); path.fill()
            Tokens.border.setStroke(); path.lineWidth = 1; path.stroke()
        }
        // Tables.
        for t in MarkdownBlocks.tables(in: text) {
            let rows = t.rowLines.map(lineRect)
            guard let first = rows.first, let last = rows.last else { continue }
            let headPipes = t.spans[0]
            let left = o.x, right = headPipes.last.map { glyphRect(NSRange(location: NSMaxRange($0), length: 1)).midX } ?? first.maxX
            let box = CGRect(x: left, y: first.minY, width: max(40, right - left), height: last.maxY - first.minY)
            let shape = NSBezierPath(roundedRect: box, xRadius: 6, yRadius: 6)
            NSGraphicsContext.saveGraphicsState()
            shape.addClip()
            Tokens.hover.setFill()
            CGRect(x: box.minX, y: first.minY, width: box.width, height: first.height).fill()
            Tokens.border.setFill()
            for r in rows.dropFirst() { CGRect(x: box.minX, y: r.minY, width: box.width, height: 1).fill() }
            for (i, row) in rows.enumerated() {
                for span in t.spans[i].dropFirst() where span.location > t.rowLines[i].location {
                    let x = glyphRect(NSRange(location: span.location - 1, length: 1)).midX
                    CGRect(x: x, y: row.minY, width: 1, height: row.height).fill()
                }
            }
            NSGraphicsContext.restoreGraphicsState()
            Tokens.borderStrong.setStroke()
            shape.lineWidth = 1
            shape.stroke()
        }
        // Block quotes: a 2 pt bar down the leading edge of each run of quoted lines.
        // Not inside code, and not a callout (a quote with a marker, drawn as a box below).
        let fenced = MarkdownBlocks.fences(in: text).map { NSRange(location: $0.open.location, length: ($0.close.map(NSMaxRange) ?? ns.length) - $0.open.location) }
            + MarkdownBlocks.callouts(in: text).map(\.range)
        var quoteRun: (top: CGFloat, bottom: CGFloat)?
        func endQuote() {
            guard let run = quoteRun else { return }
            Tokens.borderStrong.setFill()
            NSBezierPath(roundedRect: CGRect(x: o.x + 1, y: run.top + 2, width: 2, height: max(0, run.bottom - run.top - 4)), xRadius: 1, yRadius: 1).fill()
            quoteRun = nil
        }
        var at = 0
        while at < ns.length {
            let line = ns.lineRange(for: NSRange(location: at, length: 0))
            let quoted = ns.substring(with: line).hasPrefix(">") && !fenced.contains { NSLocationInRange(line.location, $0) }
            if quoted {
                let g = lm.glyphIndexForCharacter(at: line.location)
                let used = lm.lineFragmentUsedRect(forGlyphAt: g, effectiveRange: nil).offsetBy(dx: o.x, dy: o.y)
                let last = lm.lineFragmentUsedRect(forGlyphAt: lm.glyphIndexForCharacter(at: max(line.location, NSMaxRange(line) - 1)), effectiveRange: nil).offsetBy(dx: o.x, dy: o.y)
                quoteRun = (quoteRun?.top ?? used.minY, last.maxY)
            } else {
                endQuote()
            }
            at = NSMaxRange(line)
        }
        endQuote()
        // Callouts.
        for c in MarkdownBlocks.callouts(in: text) where !c.body.isEmpty {
            let top = lineRect(c.body[0]), bottom = lineRect(c.body[c.body.count - 1])
            let used = lm.lineFragmentUsedRect(forGlyphAt: lm.glyphIndexForCharacter(at: min(ns.length - 1, c.body[c.body.count - 1].location)), effectiveRange: nil)
            let box = CGRect(x: o.x, y: top.minY + 4, width: tc.size.width, height: (o.y + used.maxY) - top.minY + 4)
            let tint = BlockStyler.color(c.color)
            tint.withAlphaComponent(0.11).setFill()
            let path = NSBezierPath(roundedRect: box, xRadius: 8, yRadius: 8)
            path.fill()
            tint.withAlphaComponent(0.28).setStroke()
            path.lineWidth = 1
            path.stroke()
            let iconY = top.minY + 4 + 9
            if c.icon.hasPrefix(":"), let url = MarkdownStyler.customEmojiURL(c.icon.trimmingCharacters(in: CharacterSet(charactersIn: ":"))),
               let img = MediaCache.shared.image(url) {
                img.draw(in: CGRect(x: box.minX + 11, y: iconY, width: 16, height: 16))
            } else {
                (c.icon as NSString).draw(at: CGPoint(x: box.minX + 10, y: iconY - 1), withAttributes: [.font: NSFont.systemFont(ofSize: 14)])
            }
        }
        // Mention chips with their live title, over the room the styler kept.
        if let storage = tv.textStorage {
            let font = Typeface.platform(tv.style.size - 0.5, .medium)
            storage.enumerateAttribute(.mentionChip, in: NSRange(location: 0, length: storage.length)) { value, range, _ in
                guard let chip = value as? MentionChipInfo else { return }
                drawChip(chip, at: range.location, font: font, in: tv)
            }
            // List markers of read-only text, as bullets over the marker the styler cleared.
            let bullet: [NSAttributedString.Key: Any] = [.font: Typeface.platform(tv.style.size), .foregroundColor: tv.style.soft]
            storage.enumerateAttribute(.readingBullet, in: NSRange(location: 0, length: storage.length)) { value, range, _ in
                guard value != nil else { return }
                let r = glyphRect(NSRange(location: range.location, length: 1))
                let size = ("•" as NSString).size(withAttributes: bullet)
                ("•" as NSString).draw(at: CGPoint(x: r.midX - size.width / 2, y: r.midY - size.height / 2), withAttributes: bullet)
            }
        }
        // Collapsible sections.
        for (n, t) in MarkdownBlocks.toggles(in: text).enumerated() {
            let open = tv.style.toggleOverrides[n] ?? t.isOpen
            let title = glyphRect(t.title.length > 0 ? t.title : t.head)
            let cy = title.midY, cx = o.x + 7
            let p = NSBezierPath()
            if open {
                p.move(to: CGPoint(x: cx - 4.5, y: cy - 2.5)); p.line(to: CGPoint(x: cx + 4.5, y: cy - 2.5)); p.line(to: CGPoint(x: cx, y: cy + 3))
            } else {
                p.move(to: CGPoint(x: cx - 2.5, y: cy - 4.5)); p.line(to: CGPoint(x: cx + 3, y: cy)); p.line(to: CGPoint(x: cx - 2.5, y: cy + 4.5))
            }
            p.close()
            Tokens.text2.setFill()
            p.fill()
        }
    }

    /// The rect a mention chip takes in the text view.
    static func chipRect(at index: Int, width: CGFloat, font: NSFont, in tv: MarkdownNSTextView) -> CGRect? {
        guard let lm = tv.layoutManager, index < (tv.string as NSString).length else { return nil }
        let g = lm.glyphIndexForCharacter(at: index)
        let frag = lm.lineFragmentRect(forGlyphAt: g, effectiveRange: nil)
        let loc = lm.location(forGlyphAt: g)
        let o = tv.textContainerOrigin
        let baseline = o.y + frag.minY + loc.y
        return CGRect(x: o.x + frag.minX + loc.x, y: baseline - font.ascender - 2, width: width, height: font.ascender - font.descender + 4)
    }

    static func drawChip(_ chip: MentionChipInfo, at index: Int, font: NSFont, in tv: MarkdownNSTextView) {
        guard let box = chipRect(at: index, width: chip.width, font: font, in: tv) else { return }
        let accent = tv.style.accent
        accent.withAlphaComponent(0.1).setFill()
        NSBezierPath(roundedRect: box, xRadius: 4, yRadius: 4).fill()
        var x = box.minX + MentionChipInfo.padding
        let iconRect = CGRect(x: x, y: box.midY - MentionChipInfo.icon / 2, width: MentionChipInfo.icon, height: MentionChipInfo.icon)
        switch chip.display.icon {
        case .status(let type)?:
            if let ctx = NSGraphicsContext.current?.cgContext {
                let color = chip.state.map { NSColor(hexString: $0.color) } ?? Tokens.text2
                IconDrawing.status(ctx, in: iconRect, type: type, progress: chip.state?.progress ?? 0, color: color.cgColor, background: Tokens.panel.cgColor)
            }
        case .project?, .page?:
            if let e = chip.emoji, !e.isEmpty, e.unicodeScalars.first?.properties.isEmojiPresentation == true || e.count == 1 {
                (e as NSString).draw(at: CGPoint(x: iconRect.minX - 1, y: iconRect.minY - 2), withAttributes: [.font: NSFont.systemFont(ofSize: 11)])
            } else if let img = NSImage(named: chip.display.icon == .project ? "lucide.box" : "lucide.file-text") {
                let tint = chip.color.map { NSColor(hexString: $0) } ?? Tokens.text2
                let tinted = NSImage(size: iconRect.size, flipped: false) { r in
                    img.draw(in: r)
                    tint.set()
                    r.fill(using: .sourceAtop)
                    return true
                }
                tinted.draw(in: iconRect)
            }
        case .pullRequest(let state)?:
            // The state as the attachment list shows it (`PRState`): open, draft, merged, closed.
            let color: NSColor = switch state {
            case "merged": NSColor(hexString: "#8E6CEF")
            case "closed", "draft": NSColor(hexString: "#8A8F98")
            default: NSColor(hexString: "#3FA66B")
            }
            let symbol = state == "merged" ? "arrow.triangle.merge" : state == "closed" ? "xmark.circle" : "arrow.triangle.pull"
            if let img = NSImage(systemSymbolName: symbol, accessibilityDescription: PRState.title(state))?.withSymbolConfiguration(.init(pointSize: 10, weight: .semibold)) {
                let tinted = NSImage(size: img.size, flipped: false) { r in
                    img.draw(in: r)
                    color.set()
                    r.fill(using: .sourceAtop)
                    return true
                }
                let s = tinted.size
                tinted.draw(in: CGRect(x: iconRect.midX - s.width / 2, y: iconRect.midY - s.height / 2, width: s.width, height: s.height))
            }
        case nil: break
        }
        if chip.display.icon != nil { x += MentionChipInfo.icon + MentionChipInfo.gap }
        (chip.display.text as NSString).draw(at: CGPoint(x: x, y: box.minY + 2), withAttributes: [.font: font, .foregroundColor: accent])
    }

    /// The section whose chevron (or title line start) is at `point`, by index.
    static func toggle(at point: CGPoint, in tv: MarkdownNSTextView) -> (index: Int, toggle: MarkdownBlocks.Toggle)? {
        guard let lm = tv.layoutManager, point.x - tv.textContainerOrigin.x < BlockStyler.toggleIndent else { return nil }
        let ns = tv.string as NSString
        for (n, t) in MarkdownBlocks.toggles(in: tv.string).enumerated() where ns.length > 0 {
            let g = lm.glyphIndexForCharacter(at: min(ns.length - 1, t.head.location))
            let r = lm.lineFragmentRect(forGlyphAt: g, effectiveRange: nil).offsetBy(dx: tv.textContainerOrigin.x, dy: tv.textContainerOrigin.y)
            if point.y >= r.minY && point.y <= r.maxY { return (n, t) }
        }
        return nil
    }
}
#endif
