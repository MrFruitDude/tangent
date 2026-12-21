import Foundation
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// Styles Markdown source in place: headings get size and weight, emphasis turns bold or
/// slanted, code goes monospaced, links take the accent colour, and the syntax characters
/// fade back so the text reads as formatted while staying plain Markdown underneath.
@MainActor
enum MarkdownStyler {
    struct Style {
        var size: CGFloat = 14.5
        var lineSpacing: CGFloat = 4
        var text = Tokens.text
        var faint = Tokens.text3
        var soft = Tokens.text2
        var accent = Tokens.accent
        var codeBackground = Tokens.hover
        /// The text width, which sets how tall embedded media is.
        var width: CGFloat = 600
        /// Shade template placeholders, `{{…}}`. Only the new-issue composer and the template
        /// editor turn this on; everywhere else braces are plain text.
        var prompts = false
        /// Collapsible sections opened or closed on screen only (read-only text), by index.
        var toggleOverrides: [Int: Bool] = [:]
        /// A focused, editable editor's selection: ```mermaid source shows only while it touches
        /// the block (`MarkdownBlocks.mermaidSourceShown`). Nil (unfocused, read-only) shows
        /// diagrams only.
        var editingSelection: NSRange?
        /// The syntax takes no room, list markers read as bullets and media shows without its
        /// source (`MarkdownBlocks.readingSyntax`). Read-only text and
        /// the macOS editors (with `revealing`) use it; the iOS editors still show the syntax
        /// faintly.
        var reading = false
        /// In a focused editor, the lines being written (`MarkdownBlocks.revealedRange`): their
        /// syntax stays visible, faint, so it can be edited. Nil reveals nothing.
        var revealing: NSRange?

        /// The opening-fence locations of the closed ```mermaid blocks whose source is hidden.
        func hiddenMermaid(in text: String) -> Set<Int> {
            #if os(macOS)
            let available = !MermaidRenderer.diagramsOff
            #else
            let available = true
            #endif
            let shown = MarkdownBlocks.mermaidSourceShown(in: text, selection: editingSelection ?? NSRange(location: 0, length: 0), focused: editingSelection != nil, diagramsAvailable: available)
            return Set(zip(MarkdownBlocks.mermaidBlocks(in: text), shown).filter { !$0.1 }.map(\.0.open.location))
        }
    }

    /// A workspace emoji's image address by name, for `:name:` in text (`InlineEmoji`). Set
    /// once by the app; nil leaves the name as text.
    static var customEmojiURL: (String) -> String? = { _ in nil }

    static func attributed(_ markdown: String, style: Style = Style()) -> NSAttributedString {
        let s = NSMutableAttributedString(string: markdown)
        apply(to: s, style: style)
        return s
    }

    /// Restyles the whole string. Descriptions are short, so a full pass per edit is cheap.
    static func apply(to s: NSMutableAttributedString, style: Style) {
        let full = NSRange(location: 0, length: s.length)
        let body = Typeface.platform(style.size)
        let para = NSMutableParagraphStyle()
        para.lineSpacing = style.lineSpacing
        para.paragraphSpacing = 6
        s.beginEditing()
        s.setAttributes([.font: body, .foregroundColor: style.text, .paragraphStyle: para], range: full)
        let text = s.string as NSString

        // Fenced code blocks first; nothing inside them is styled further.
        var fenced: [NSRange] = []
        each(#"(?ms)^```[^\n]*\n.*?(^```\s*$|\z)"#, text) { m in
            fenced.append(m.range)
            s.addAttributes([.font: mono(style.size - 1), .backgroundColor: style.codeBackground], range: m.range)
            fade(s, m.range(at: 0).location, 3, style)
            if m.range(at: 1).location != NSNotFound { s.addAttribute(.foregroundColor, value: style.faint, range: m.range(at: 1)) }
        }
        func inCode(_ r: NSRange) -> Bool { fenced.contains { NSIntersectionRange($0, r).length > 0 } }

        // Headings.
        each(#"(?m)^(#{1,4}) +(.*)$"#, text) { m in
            guard !inCode(m.range) else { return }
            let level = m.range(at: 1).length
            let size: CGFloat = [0, 22, 18, 16, 15][level]
            let p = para.mutableCopy() as! NSMutableParagraphStyle
            p.paragraphSpacingBefore = level <= 2 ? 10 : 6
            s.addAttributes([.font: Typeface.platform(size, .semibold), .paragraphStyle: p], range: m.range)
            s.addAttribute(.foregroundColor, value: style.faint, range: NSRange(location: m.range(at: 1).location, length: level + 1))
        }
        // List, checklist and quote markers. Items of one list sit at the line spacing, with no
        // paragraph gap between them; the last item keeps it, before the text that follows.
        let listLine = try! NSRegularExpression(pattern: #"^[ \t]*([-*+]|\d{1,5}\.) "#)
        each(#"(?m)^[ \t]*([-*+]|\d{1,5}\.)( \[[ xX]\])? "#, text) { m in
            guard !inCode(m.range) else { return }
            let line = text.lineRange(for: m.range)
            if NSMaxRange(line) < text.length {
                let next = text.lineRange(for: NSRange(location: NSMaxRange(line), length: 0))
                if listLine.firstMatch(in: text as String, range: next) != nil {
                    let tight = para.mutableCopy() as! NSMutableParagraphStyle
                    tight.paragraphSpacing = 0
                    s.addAttribute(.paragraphStyle, value: tight, range: line)
                }
            }
            s.addAttribute(.foregroundColor, value: style.soft, range: m.range)
            if m.range(at: 2).location != NSNotFound {
                s.addAttribute(.font, value: mono(style.size - 1), range: m.range(at: 2))
                let box = text.substring(with: m.range(at: 2))
                if box.contains("x") || box.contains("X") {
                    // Checked item: the rest of the line reads as done.
                    let line = text.lineRange(for: m.range)
                    let rest = NSRange(location: NSMaxRange(m.range), length: max(0, NSMaxRange(line) - NSMaxRange(m.range)))
                    s.addAttributes([.foregroundColor: style.faint, .strikethroughStyle: NSUnderlineStyle.single.rawValue], range: rest)
                }
            }
        }
        // Block quotes: indented past the 2 pt bar drawn at their leading edge (`BlockDecor`).
        let quoteIndent = MarkdownStyler.quoteIndent
        let callouts = MarkdownBlocks.callouts(in: s.string).map(\.range)
        each(#"(?m)^> ?(.*)$"#, text) { m in
            guard !inCode(m.range) else { return }
            s.addAttribute(.foregroundColor, value: style.soft, range: m.range)
            fade(s, m.range.location, 1, style)
            guard !callouts.contains(where: { NSLocationInRange(m.range.location, $0) }) else { return }
            let q = para.mutableCopy() as! NSMutableParagraphStyle
            q.firstLineHeadIndent = quoteIndent
            q.headIndent = quoteIndent
            let line = text.lineRange(for: m.range)
            if NSMaxRange(line) < text.length, text.substring(with: text.lineRange(for: NSRange(location: NSMaxRange(line), length: 0))).hasPrefix(">") {
                q.paragraphSpacing = 0
            }
            s.addAttribute(.paragraphStyle, value: q, range: line)
        }
        each(#"(?m)^(-{3,}|\*{3,})\s*$"#, text) { m in
            guard !inCode(m.range) else { return }
            s.addAttribute(.foregroundColor, value: style.faint, range: m.range)
        }

        // Inline code before emphasis, so `**` inside code stays literal.
        var codeSpans: [NSRange] = []
        each(#"`([^`\n]+)`"#, text) { m in
            guard !inCode(m.range) else { return }
            codeSpans.append(m.range)
            s.addAttributes([.font: mono(style.size - 1), .backgroundColor: style.codeBackground], range: m.range(at: 1))
            fade(s, m.range.location, 1, style)
            fade(s, NSMaxRange(m.range) - 1, 1, style)
        }
        func skip(_ r: NSRange) -> Bool { inCode(r) || codeSpans.contains { NSIntersectionRange($0, r).length > 0 } }

        each(#"(\*\*|__)(?=\S)(.+?)(?<=\S)\1"#, text) { m in
            guard !skip(m.range) else { return }
            setWeight(s, m.range(at: 2), .semibold, base: style.size)
            fade(s, m.range.location, 2, style)
            fade(s, NSMaxRange(m.range) - 2, 2, style)
        }
        each(#"(?<![\*\w])(\*|_)(?=[^\s*_])(.+?)(?<=[^\s*_])\1(?![\*\w])"#, text) { m in
            guard !skip(m.range) else { return }
            s.addAttribute(.obliqueness, value: 0.18, range: m.range(at: 2))
            fade(s, m.range.location, 1, style)
            fade(s, NSMaxRange(m.range) - 1, 1, style)
        }
        each(#"<u>(?=\S)(.+?)(?<=\S)</u>"#, text) { m in
            guard !skip(m.range) else { return }
            s.addAttribute(.underlineStyle, value: NSUnderlineStyle.single.rawValue, range: m.range(at: 1))
            fade(s, m.range.location, 3, style)
            fade(s, NSMaxRange(m.range) - 4, 4, style)
        }
        each(#"~~(?=\S)(.+?)(?<=\S)~~"#, text) { m in
            guard !skip(m.range) else { return }
            s.addAttribute(.strikethroughStyle, value: NSUnderlineStyle.single.rawValue, range: m.range(at: 1))
            fade(s, m.range.location, 2, style)
            fade(s, NSMaxRange(m.range) - 2, 2, style)
        }

        // Media, on its own line or inside a paragraph: the syntax goes small and faint, and
        // the paragraph leaves room below it where the text view draws the images or players
        // (stacked when a paragraph holds several).
        var embedSpans: [NSRange] = []
        var room: [Int: (line: NSRange, height: CGFloat)] = [:]
        for e in MediaEmbed.find(in: s.string) where !skip(e.range) {
            embedSpans.append(e.range)
            let h = MediaCache.shared.size(of: e, width: style.width).height
            s.addAttributes([.font: Typeface.platform(style.size - 2.5), .foregroundColor: style.faint], range: e.range)
            if h > 0 { room[e.line.location, default: (e.line, 0)].height += h + 8 }
        }
        for (_, r) in room {
            let target = r.line.length > 0 ? r.line : NSRange(location: r.line.location, length: 0)
            guard target.length > 0 else { continue }
            let existing = s.attribute(.paragraphStyle, at: target.location, effectiveRange: nil) as? NSParagraphStyle ?? para
            let p = existing.mutableCopy() as! NSMutableParagraphStyle
            p.paragraphSpacing = r.height + 6
            s.addAttribute(.paragraphStyle, value: p, range: target)
        }

        // Links: [text](url). Mentions and `@page` references use the same form with a
        // tangent:// URL (`MarkdownBlocks.chipLinks`): their brackets and URL take no space.
        var linkSpans: [NSRange] = []
        let chips = Dictionary(MarkdownBlocks.chipLinks(in: s.string).map { ("\($0.range.location),\($0.range.length)", $0) }, uniquingKeysWith: { a, _ in a })
        each(#"\[([^\]\n]+)\]\(([^)\s]+)\)"#, text) { m in
            guard !skip(m.range), !embedSpans.contains(where: { NSIntersectionRange($0, m.range).length > 0 }) else { return }
            linkSpans.append(m.range)
            let url = text.substring(with: m.range(at: 2))
            let label = m.range(at: 1)
            s.addAttribute(.foregroundColor, value: style.accent, range: label)
            let open = NSRange(location: m.range.location, length: 1)
            let tail = NSRange(location: NSMaxRange(label), length: NSMaxRange(m.range) - NSMaxRange(label))
            if let chip = chips["\(m.range.location),\(m.range.length)"] {
                // A mention reads as "@Name", a page reference as its title (a chip, BlockStyler).
                setWeight(s, label, .medium, base: style.size)
                for r in chip.hidden {
                    s.addAttributes([.font: Typeface.platform(0.01), .foregroundColor: PlatformColor.clear, .kern: -0.01], range: r)
                }
                if chip.kind != .person, let u = URL(string: url) { s.addAttribute(.link, value: u, range: label) }
                return
            }
            if let u = URL(string: url) { s.addAttribute(.link, value: u, range: label) }
            s.addAttribute(.foregroundColor, value: style.faint, range: open)
            s.addAttribute(.foregroundColor, value: style.faint, range: tail)
        }
        // Workspace emoji written `:name:` show as their image (InlineEmoji.swift).
        InlineEmoji.style(s, size: style.size, font: body, url: customEmojiURL) { r in
            skip(r) || linkSpans.contains { NSIntersectionRange($0, r).length > 0 } || embedSpans.contains { NSIntersectionRange($0, r).length > 0 }
        }
        // Bare URLs.
        each(#"(?<![\(\[])\bhttps?://[^\s)\]]+"#, text) { m in
            guard !skip(m.range), !linkSpans.contains(where: { NSIntersectionRange($0, m.range).length > 0 }),
                  let u = URL(string: text.substring(with: m.range)) else { return }
            s.addAttributes([.foregroundColor: style.accent, .link: u], range: m.range)
        }
        // Template placeholder text, `{{what to write here}}` (`Placeholders` in TangentKit): a
        // faint slanted prompt on a tint, braces almost gone, so it reads as "fill this in".
        if style.prompts { each(#"\{\{([^\n{}]*)\}\}"#, text) { m in
            guard !skip(m.range) else { return }
            s.addAttributes([.foregroundColor: style.faint, .obliqueness: 0.12, .backgroundColor: style.codeBackground], range: m.range)
            for r in [NSRange(location: m.range.location, length: 2), NSRange(location: NSMaxRange(m.range) - 2, length: 2)] {
                s.addAttributes([.font: Typeface.platform(style.size - 5), .foregroundColor: style.faint.withAlphaComponent(0.5)], range: r)
            }
        } }
        // Tables, sections, callouts, chips and the room under diagrams (EditorBlocks.swift).
        BlockStyler.apply(s, style: style, para: para)
        if style.reading {
            let syntax = MarkdownBlocks.readingSyntax(in: s.string, revealing: style.revealing)
            for r in syntax.hidden where !embedSpans.contains(where: { NSIntersectionRange($0, r).length > 0 }) {
                BlockStyler.hide(s, r)
            }
            // Media shows as the image or player alone; its `![…](…)` source only while it is
            // being edited. The source keeps its (small) size and only turns invisible: the
            // image is placed from that line, so collapsing it would move the image over the
            // text above.
            for e in embedSpans where style.revealing.map({ NSIntersectionRange($0, e).length == 0 && !($0.location >= e.location && $0.location <= NSMaxRange(e)) }) ?? true {
                s.addAttribute(.foregroundColor, value: PlatformColor.clear, range: e)
                s.removeAttribute(.link, range: e)
                // A line that holds only the media takes no height of its own: the image sits
                // where the line was, and the room below it (its paragraph spacing) stays.
                let line = text.lineRange(for: e)
                let rest = text.substring(with: line).trimmingCharacters(in: .whitespacesAndNewlines)
                if rest == text.substring(with: e) {
                    BlockStyler.hide(s, e)
                    let existing = s.attribute(.paragraphStyle, at: e.location, effectiveRange: nil) as? NSParagraphStyle ?? para
                    let p = existing.mutableCopy() as! NSMutableParagraphStyle
                    p.minimumLineHeight = MarkdownStyler.hiddenMediaLineHeight
                    p.maximumLineHeight = MarkdownStyler.hiddenMediaLineHeight
                    p.lineSpacing = 0
                    s.addAttribute(.paragraphStyle, value: p, range: line)
                }
            }
            // Drawn over the cleared marker: by `BlockDecor` on macOS, by a label on iOS.
            for b in syntax.bullets where b < s.length {
                s.addAttributes([.readingBullet: true, .foregroundColor: PlatformColor.clear], range: NSRange(location: b, length: 1))
            }
            // A single blank line between two blocks is a small gap, not a full empty line plus
            // paragraph spacing: a paragraph, the list under it and a quote after it sit one
            // block gap apart, as rich text does (round 3). The line being written keeps its
            // full height, so the caret on it is full size.
            for line in MarkdownBlocks.blockGapLines(in: s.string, revealing: style.revealing) {
                let p = NSMutableParagraphStyle()
                p.minimumLineHeight = CGFloat(SharedLook.blockGapLine)
                p.maximumLineHeight = CGFloat(SharedLook.blockGapLine)
                p.lineSpacing = 0
                p.paragraphSpacing = 0
                s.addAttribute(.paragraphStyle, value: p, range: line)
            }
        }
        s.endEditing()
    }

    /// How far a block quote's text sits in from its bar.
    static let quoteIndent: CGFloat = 14
    /// The height a media line keeps while its source is hidden: next to nothing.
    static let hiddenMediaLineHeight: CGFloat = 1

    // MARK: Helpers

    private static var cache: [String: NSRegularExpression] = [:]

    private static func each(_ pattern: String, _ text: NSString, _ body: (NSTextCheckingResult) -> Void) {
        let re: NSRegularExpression
        if let c = cache[pattern] { re = c } else {
            re = try! NSRegularExpression(pattern: pattern)
            cache[pattern] = re
        }
        for m in re.matches(in: text as String, range: NSRange(location: 0, length: text.length)) { body(m) }
    }

    private static func fade(_ s: NSMutableAttributedString, _ location: Int, _ length: Int, _ style: Style) {
        guard location >= 0, location + length <= s.length else { return }
        s.addAttribute(.foregroundColor, value: style.faint, range: NSRange(location: location, length: length))
    }

    private static func mono(_ size: CGFloat) -> PlatformFont { PlatformFont.monospacedSystemFont(ofSize: size, weight: .regular) }

    /// Heavier weight at each run's own size (so bold inside a heading stays heading-sized).
    private static func setWeight(_ s: NSMutableAttributedString, _ range: NSRange, _ weight: Typeface.Weight, base: CGFloat) {
        s.enumerateAttribute(.font, in: range) { value, r, _ in
            let size = (value as? PlatformFont)?.pointSize ?? base
            let isMono = (value as? PlatformFont)?.fontName.lowercased().contains("mono") ?? false
            if !isMono { s.addAttribute(.font, value: Typeface.platform(size, weight == .medium && size > base ? .semibold : weight), range: r) }
        }
    }
}
