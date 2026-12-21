import Foundation

// Read-only Markdown (comments, updates, anything not being edited) shows formatted text with no
// syntax left over: `**GitHub**` reads as a bold GitHub, `[CI](url)` as a link
// named CI, `- item` as a bulleted item. The editor keeps the syntax faintly visible instead.
// The Markdown itself is never rewritten: the styler hides these ranges and draws the bullets.
// Raw HTML is never interpreted; it stays visible as text.

extension MarkdownBlocks {
    public struct ReadingSyntax: Equatable, Sendable {
        /// Syntax characters that take no room when read.
        public var hidden: [NSRange]
        /// Locations of `-`, `*` or `+` list markers to draw as a bullet.
        public var bullets: [Int]
    }

    private static let reading: [String: NSRegularExpression] = {
        let p: [String: String] = [
            "heading": #"(?m)^(#{1,4} +)"#,
            "list": #"(?m)^[ \t]*([-*+])( \[[ xX]\])? "#,
            "quote": #"(?m)^(> ?)"#,
            "code": #"`[^`\n]+`"#,
            "bold": #"(\*\*|__)(?=\S)(.+?)(?<=\S)\1"#,
            "italic": #"(?<![\*\w])(\*|_)(?=[^\s*_])(.+?)(?<=[^\s*_])\1(?![\*\w])"#,
            "tag": #"<(u|mark)>(?=\S)(.+?)(?<=\S)</\1>"#,
            "strike": #"~~(?=\S)(.+?)(?<=\S)~~"#,
            "link": #"(?<!!)\[([^\]\n]+)\]\(([^)\s]+)\)"#,
        ]
        return p.mapValues { try! NSRegularExpression(pattern: $0) }
    }()

    /// What to hide and where to draw bullets when `text` is read, not edited. Nothing inside
    /// fenced or inline code is touched (only the fences and backticks go); mentions and other
    /// `tangent://` chips, and media embeds (`![…](…)`), keep their own drawing.
    public static func readingSyntax(in text: String) -> ReadingSyntax {
        let ns = text as NSString
        let all = NSRange(location: 0, length: ns.length)
        var hidden: [NSRange] = [], bullets: [Int] = []
        var code: [NSRange] = []
        // Fences: the opening and closing lines' characters (the newlines stay).
        for f in fences(in: text) where f.language != "mermaid" {
            hidden.append(f.open)
            if let close = f.close { hidden.append(close) }
            code.append(NSRange(location: f.open.location, length: (f.close.map(NSMaxRange) ?? ns.length) - f.open.location))
        }
        func inCode(_ r: NSRange) -> Bool { code.contains { NSIntersectionRange($0, r).length > 0 || ($0.location <= r.location && r.location < NSMaxRange($0)) } }
        func each(_ key: String, _ body: (NSTextCheckingResult) -> Void) {
            for m in reading[key]!.matches(in: text, range: all) where !inCode(m.range) { body(m) }
        }
        each("code") { m in
            code.append(m.range)
            hidden.append(NSRange(location: m.range.location, length: 1))
            hidden.append(NSRange(location: NSMaxRange(m.range) - 1, length: 1))
        }
        each("heading") { hidden.append($0.range(at: 1)) }
        each("quote") { hidden.append($0.range(at: 1)) }
        each("list") { m in
            if m.range(at: 2).location != NSNotFound {
                // A checklist item shows its box, not a bullet.
                hidden.append(NSRange(location: m.range(at: 1).location, length: m.range(at: 2).location + 1 - m.range(at: 1).location))
            } else {
                bullets.append(m.range(at: 1).location)
            }
        }
        each("bold") { m in
            hidden.append(NSRange(location: m.range.location, length: 2))
            hidden.append(NSRange(location: NSMaxRange(m.range) - 2, length: 2))
        }
        each("italic") { m in
            // A list marker (`* item`) is not emphasis.
            guard !bullets.contains(m.range.location) else { return }
            hidden.append(NSRange(location: m.range.location, length: 1))
            hidden.append(NSRange(location: NSMaxRange(m.range) - 1, length: 1))
        }
        each("tag") { m in
            let open = m.range(at: 2).location - m.range.location
            hidden.append(NSRange(location: m.range.location, length: open))
            hidden.append(NSRange(location: NSMaxRange(m.range(at: 2)), length: NSMaxRange(m.range) - NSMaxRange(m.range(at: 2))))
        }
        each("strike") { m in
            hidden.append(NSRange(location: m.range.location, length: 2))
            hidden.append(NSRange(location: NSMaxRange(m.range) - 2, length: 2))
        }
        each("link") { m in
            let url = ns.substring(with: m.range(at: 2))
            guard !url.hasPrefix("tangent://") else { return }
            let label = m.range(at: 1)
            hidden.append(NSRange(location: m.range.location, length: 1))
            hidden.append(NSRange(location: NSMaxRange(label), length: NSMaxRange(m.range) - NSMaxRange(label)))
        }
        // Inside code spans nothing else counts.
        let spans = code
        hidden = hidden.filter { r in
            !spans.contains { s in s.location < r.location && NSMaxRange(r) < NSMaxRange(s) }
        }
        return ReadingSyntax(hidden: hidden.sorted { $0.location < $1.location }, bullets: bullets.sorted())
    }

    /// The single blank lines that only separate two blocks (paragraph, list, quote, heading), as
    /// whole line ranges, newline included. Read formatted, each takes a small gap
    /// (`SharedLook.blockGapLine`) instead of a full empty line plus paragraph spacing, so a
    /// paragraph, the list under it and the quote after that sit one block gap apart (round 3).
    /// Runs of blank lines, blank lines inside fenced code and the lines being edited
    /// (`revealing`) keep their full height, so the caret on one is full size.
    public static func blockGapLines(in text: String, revealing: NSRange? = nil) -> [NSRange] {
        let ns = text as NSString
        var lines: [NSRange] = []
        var at = 0
        while at < ns.length {
            let l = ns.lineRange(for: NSRange(location: at, length: 0))
            lines.append(l)
            at = NSMaxRange(l)
        }
        func blank(_ i: Int) -> Bool { ns.substring(with: lines[i]).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        let fenced = fences(in: text).map { f in NSRange(location: f.open.location, length: (f.close.map(NSMaxRange) ?? ns.length) - f.open.location) }
        var out: [NSRange] = []
        for i in lines.indices where i > 0 && i < lines.count - 1 && blank(i) && !blank(i - 1) && !blank(i + 1) {
            let l = lines[i]
            if fenced.contains(where: { NSLocationInRange(l.location, $0) }) { continue }
            if let rev = revealing, NSLocationInRange(l.location, rev) || (rev.length == 0 && rev.location == l.location) { continue }
            out.append(l)
        }
        return out
    }

    /// The part of `text` whose syntax an editor shows while someone types in it: every whole
    /// line the selection touches, or a whole fenced block when the caret is in one (its fences
    /// included). Everything else reads formatted
    /// except where you are writing. Nil when the editor isn't focused: nothing is revealed.
    public static func revealedRange(in text: String, selection: NSRange, focused: Bool) -> NSRange? {
        guard focused else { return nil }
        let ns = text as NSString
        let loc = min(max(0, selection.location), ns.length), end = min(max(loc, NSMaxRange(selection)), ns.length)
        var r = ns.lineRange(for: NSRange(location: loc, length: end - loc))
        for f in fences(in: text) {
            let block = NSRange(location: f.open.location, length: (f.close.map(NSMaxRange) ?? ns.length) - f.open.location)
            if NSIntersectionRange(block, r).length > 0 || (block.location <= loc && loc <= NSMaxRange(block)) { r = NSUnionRange(r, block) }
        }
        return r
    }

    /// `readingSyntax`, with the syntax inside `revealing` left visible (no hidden ranges and
    /// no drawn bullets there): the lines being edited (`revealedRange`).
    public static func readingSyntax(in text: String, revealing: NSRange?) -> ReadingSyntax {
        var s = readingSyntax(in: text)
        guard let rev = revealing else { return s }
        func inside(_ r: NSRange) -> Bool { (r.location >= rev.location && r.location < NSMaxRange(rev)) || NSIntersectionRange(r, rev).length > 0 }
        s.hidden.removeAll(where: inside)
        s.bullets.removeAll { $0 >= rev.location && $0 < NSMaxRange(rev) }
        return s
    }

    /// `text` as an editor shows it with the caret at `selection`: formatted, except the lines
    /// being edited. For tests.
    public static func editingText(_ text: String, selection: NSRange, focused: Bool) -> String {
        reading(text, readingSyntax(in: text, revealing: revealedRange(in: text, selection: selection, focused: focused)))
    }

    /// `text` as read: hidden syntax removed, list markers as "•". For tests and plain previews.
    public static func readingText(_ text: String) -> String {
        reading(text, readingSyntax(in: text))
    }

    private static func reading(_ text: String, _ s: ReadingSyntax) -> String {
        let out = NSMutableString(string: text)
        for b in s.bullets { out.replaceCharacters(in: NSRange(location: b, length: 1), with: "•") }
        var drop = IndexSet()
        for r in s.hidden { drop.insert(integersIn: r.location..<NSMaxRange(r)) }
        for r in drop.rangeView.reversed() { out.deleteCharacters(in: NSRange(location: r.lowerBound, length: r.count)) }
        return out as String
    }
}
