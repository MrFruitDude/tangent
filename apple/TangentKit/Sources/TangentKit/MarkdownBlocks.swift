import Foundation

/// Editor blocks beyond plain Markdown, each kept in a GitHub-compatible form so descriptions
/// stay readable everywhere:
///
/// - Collapsible sections: `<details open><summary>Title</summary>` … `</details>`.
/// - Code blocks: fenced with three backticks; ⌘↩ (or Return on two empty last lines) leaves one.
/// - Tables: GitHub tables (`| a | b |` over `| --- | --- |`), padded so columns line up.
/// - Callouts: GitHub alerts (`> [!NOTE]`), with an optional `<!-- callout color=… icon=… -->`
///   line before them for any colour and icon (GitHub hides the comment and still shows the alert).
/// - Dates: `[Dec 24, 2026](tangent://date/2026-12-24)`.
/// - Highlight: `<mark>…</mark>`.
/// - Link embeds: a supported address alone on its line; a plain link is `[url](url)`.
/// - Video time codes: `1:02` in text with a video; `[1:02](<video>#t=62)` starts it there.
///
/// Everything here is a pure function over text and UTF-16 ranges, like `MarkdownEditing`.
public enum MarkdownBlocks {
    // MARK: Slash menu

    /// Inserts one of the editor blocks from the slash menu at `caret` (the `/query` already
    /// removed): a table with its first header cell selected, a collapsible section with its
    /// title selected, a callout, a sample diagram, or today's date.
    public static func apply(_ block: MarkdownBlock, _ text: String, caret: Int, now: Date = Date(), calendar: Calendar = .current) -> MarkdownEdit {
        let at = NSRange(location: caret, length: 0)
        switch block {
        case .table:
            let md = emptyTable()
            let e = insertBlock(text, selection: at, block: md)
            let start = e.selection.location - (md as NSString).length
            return MarkdownEdit(e.text, cellSelection(e.text, tableAt: start, row: 0, col: 0))
        case .toggle:
            let head = "<details open><summary>"
            let md = head + "Details</summary>\n\n\n\n</details>"
            return insertBlock(text, selection: at, block: md, caret: (head as NSString).length, select: 7)
        case .callout:
            return insertBlock(text, selection: at, block: calloutMarkdown())
        case .mermaid:
            let md = "```mermaid\nflowchart TD\n  A[Start] --> B[Done]\n```"
            return insertBlock(text, selection: at, block: md, caret: (md as NSString).length - 4)
        case .date:
            return insertDate(text, range: at, date: now, calendar: calendar)
        default:
            return MarkdownEditing.apply(block, text, slash: at)
        }
    }

    // MARK: Lines

    /// Every line's range without its newline.
    static func lines(_ ns: NSString) -> [NSRange] {
        var out: [NSRange] = []
        var i = 0
        while i < ns.length {
            let r = ns.lineRange(for: NSRange(location: i, length: 0))
            var len = r.length
            if len > 0, ns.character(at: r.location + len - 1) == 0x0A { len -= 1 }
            out.append(NSRange(location: r.location, length: len))
            i = NSMaxRange(r)
        }
        if ns.length == 0 || ns.character(at: ns.length - 1) == 0x0A { out.append(NSRange(location: ns.length, length: 0)) }
        return out
    }

    static func lineIndex(_ lines: [NSRange], at location: Int) -> Int {
        for (i, l) in lines.enumerated() where location >= l.location && location <= NSMaxRange(l) { return i }
        return max(0, lines.count - 1)
    }

    static func indentOf(_ s: String) -> Int { s.prefix { $0 == " " || $0 == "\t" }.count }

    // MARK: Code blocks

    public struct Fence: Equatable, Sendable {
        /// The opening line (```lang).
        public var open: NSRange
        /// The closing line, nil while the block is still open at the end of the text.
        public var close: NSRange?
        public var language: String
        /// The lines between the fences.
        public var body: NSRange
    }

    // MARK: Mermaid source, shown only while editing it

    /// The ```mermaid blocks of `text`, closed or still being typed.
    public static func mermaidBlocks(in text: String) -> [Fence] {
        fences(in: text).filter { $0.language == "mermaid" }
    }

    /// For each ```mermaid block, whether its source shows: yes while a focused editor's caret or selection touches the
    /// block, from the start of its opening fence to the end of its closing one, and always for a
    /// block still being typed (no closing fence, so no diagram yet).
    /// When diagrams cannot be drawn (`diagramsAvailable` false: the renderer is off) every
    /// block's source shows, so nothing is hidden behind a diagram that never comes.
    public static func mermaidSourceShown(in text: String, selection: NSRange, focused: Bool, diagramsAvailable: Bool = true) -> [Bool] {
        mermaidBlocks(in: text).map { f in
            guard diagramsAvailable, let close = f.close else { return true }
            guard focused else { return false }
            let start = f.open.location, end = NSMaxRange(close)
            return selection.location <= end && NSMaxRange(selection) >= start
        }
    }

    /// Where a click on a diagram puts the caret: the start of its source.
    public static func mermaidClickCaret(_ f: Fence) -> Int { f.body.location }

    public static func fences(in text: String) -> [Fence] {
        let ns = text as NSString
        var out: [Fence] = []
        var open: (NSRange, String)?
        for l in lines(ns) {
            let s = ns.substring(with: l)
            let t = s.trimmingCharacters(in: .whitespaces)
            guard t.hasPrefix("```") else { continue }
            if let (o, lang) = open {
                out.append(Fence(open: o, close: l, language: lang, body: NSRange(location: 0, length: 0)))
                open = nil
            } else {
                open = (l, String(t.dropFirst(3)).trimmingCharacters(in: .whitespaces).lowercased())
            }
        }
        if let (o, lang) = open { out.append(Fence(open: o, close: nil, language: lang, body: NSRange(location: 0, length: 0))) }
        // Body: from after the opening line's newline to before the closing line's newline.
        return out.map { f in
            var f = f
            let start = min(NSMaxRange(f.open) + 1, ns.length)
            let end = f.close.map { max(start, $0.location - 1) } ?? ns.length
            f.body = NSRange(location: start, length: max(0, end - start))
            return f
        }
    }

    /// The fenced block holding `location` (on its fences or between them).
    public static func fence(in text: String, at location: Int) -> Fence? {
        fences(in: text).first { f in
            location >= f.open.location && location <= (f.close.map(NSMaxRange) ?? (text as NSString).length)
        }
    }

    static func inCode(_ fences: [Fence], _ r: NSRange, _ length: Int) -> Bool {
        fences.contains { f in
            let end = f.close.map(NSMaxRange) ?? length
            return r.location >= f.open.location && r.location <= end
        }
    }

    /// ⌘↩ in a code block: the caret goes to a fresh line after the block (the block is
    /// closed first if it was still open). Nil outside code.
    public static func exitCodeBlock(_ text: String, caret: Int) -> MarkdownEdit? {
        guard let f = fence(in: text, at: caret), caret > NSMaxRange(f.open) || caret == NSMaxRange(f.open) else { return nil }
        let ns = text as NSString
        if let close = f.close {
            let after = NSMaxRange(close)
            if after < ns.length {
                // A line follows the fence: use it when it is empty, else open one.
                let next = ns.lineRange(for: NSRange(location: after + 1, length: 0))
                let nextText = ns.substring(with: next).trimmingCharacters(in: .newlines)
                if nextText.isEmpty { return MarkdownEdit(text, NSRange(location: after + 1, length: 0)) }
                return MarkdownEdit(ns.replacingCharacters(in: NSRange(location: after, length: 0), with: "\n"), NSRange(location: after + 1, length: 0))
            }
            return MarkdownEdit(text + "\n", NSRange(location: ns.length + 1, length: 0))
        }
        let closing = (text.hasSuffix("\n") ? "" : "\n") + "```\n"
        let out = text + closing
        return MarkdownEdit(out, NSRange(location: (out as NSString).length, length: 0))
    }

    /// Return inside a code block keeps the line's indentation and never continues list
    /// markers. Return on an empty last line after another empty line leaves the block.
    public static func codeNewline(_ text: String, caret: Int) -> MarkdownEdit? {
        guard let f = fence(in: text, at: caret), caret > NSMaxRange(f.open), f.close.map({ caret <= $0.location }) ?? true else { return nil }
        let ns = text as NSString
        let line = ns.lineRange(for: NSRange(location: caret, length: 0))
        let lineText = ns.substring(with: line).trimmingCharacters(in: .newlines)
        if let close = f.close, lineText.isEmpty, NSMaxRange(line) == close.location, line.location > NSMaxRange(f.open) + 1 {
            let prev = ns.lineRange(for: NSRange(location: line.location - 1, length: 0))
            if ns.substring(with: prev).trimmingCharacters(in: .newlines).isEmpty, prev.location > NSMaxRange(f.open) {
                // Drop the two empty lines, then step out.
                let trimmed = ns.replacingCharacters(in: NSRange(location: prev.location, length: line.length + prev.length), with: "")
                return exitCodeBlock(trimmed, caret: prev.location)
            }
        }
        let indent = String(lineText.prefix { $0 == " " || $0 == "\t" })
        let insert = "\n" + indent
        return MarkdownEdit(ns.replacingCharacters(in: NSRange(location: caret, length: 0), with: insert), NSRange(location: caret + (insert as NSString).length, length: 0))
    }

    // MARK: Checklists

    static let checkMarkers = ["- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "* [X] "]

    /// The checklist box of a line: its range (`[ ]`) and whether it is ticked.
    static func checkbox(_ line: String) -> (offset: Int, checked: Bool)? {
        let indent = line.prefix { $0 == " " || $0 == "\t" }
        let rest = line.dropFirst(indent.count)
        for m in checkMarkers where rest.hasPrefix(m) {
            return ((String(indent) as NSString).length + 2, m.contains("x") || m.contains("X"))
        }
        return nil
    }

    /// Ticks or unticks the checklist item at `location`. With `cascade`, the items nested
    /// under it follow it (ticking a parent ticks its children). Nil when the line isn't one.
    public static func toggleChecklist(_ text: String, at location: Int, cascade: Bool) -> String? {
        let ns = text as NSString
        let all = lines(ns)
        let i = lineIndex(all, at: location)
        let first = ns.substring(with: all[i])
        guard let box = checkbox(first) else { return nil }
        let target = !box.checked
        var edits: [(NSRange, String)] = [(NSRange(location: all[i].location + box.offset, length: 3), target ? "[x]" : "[ ]")]
        if cascade {
            let parentIndent = indentOf(first)
            var j = i + 1
            while j < all.count {
                let s = ns.substring(with: all[j])
                if s.trimmingCharacters(in: .whitespaces).isEmpty || indentOf(s) <= parentIndent { break }
                if let b = checkbox(s) { edits.append((NSRange(location: all[j].location + b.offset, length: 3), target ? "[x]" : "[ ]")) }
                j += 1
            }
        }
        var out = text as NSString
        for (r, s) in edits.reversed() { out = out.replacingCharacters(in: r, with: s) as NSString }
        return out as String
    }

    /// ⌘⇧9: every line the selection touches becomes a checklist item, or plain text again
    /// when they all already are.
    public static func toggleChecklistLines(_ text: String, selection: NSRange) -> MarkdownEdit {
        let ns = text as NSString
        let block = ns.lineRange(for: selection)
        var chunk = ns.substring(with: block)
        let trailing = chunk.hasSuffix("\n")
        if trailing { chunk.removeLast() }
        let parts = chunk.components(separatedBy: "\n")
        let allChecklists = parts.allSatisfy { checkbox($0) != nil || $0.trimmingCharacters(in: .whitespaces).isEmpty }
        let out = parts.map { line -> String in
            if line.trimmingCharacters(in: .whitespaces).isEmpty { return line }
            let indent = String(line.prefix { $0 == " " || $0 == "\t" })
            let body = MarkdownEditing.stripPrefix(String(line.dropFirst(indent.count)))
            return allChecklists ? indent + body : indent + "- [ ] " + body
        }.joined(separator: "\n") + (trailing ? "\n" : "")
        let result = ns.replacingCharacters(in: block, with: out)
        let delta = (out as NSString).length - block.length
        if selection.length == 0 {
            // The caret stays with its text on a single line.
            let before = parts.first ?? ""
            let after = out.components(separatedBy: "\n").first ?? ""
            let shift = (after as NSString).length - (before as NSString).length
            return MarkdownEdit(result, NSRange(location: max(block.location, selection.location + shift), length: 0))
        }
        return MarkdownEdit(result, NSRange(location: block.location, length: max(0, block.length + delta - (trailing ? 1 : 0))))
    }

    // MARK: Collapsible sections

    public struct Toggle: Equatable, Sendable {
        /// From the `<details>` line to the end of `</details>` (or of the text).
        public var range: NSRange
        /// The `<details>` / `<details open>` tag.
        public var tag: NSRange
        /// The whole first line.
        public var head: NSRange
        /// The title between `<summary>` and `</summary>`.
        public var title: NSRange
        /// The lines between the first line and `</details>`.
        public var body: NSRange
        /// The `</details>` line.
        public var close: NSRange?
        public var isOpen: Bool
    }

    private static let toggleHead = try! NSRegularExpression(pattern: #"^<details( open)?>[ \t]*<summary>(.*?)</summary>[ \t]*$"#, options: [.caseInsensitive])

    public static func toggles(in text: String) -> [Toggle] {
        let ns = text as NSString
        let all = lines(ns)
        let code = fences(in: text)
        var out: [Toggle] = []
        var i = 0
        while i < all.count {
            let l = all[i]
            let s = ns.substring(with: l)
            guard !inCode(code, l, ns.length),
                  let m = toggleHead.firstMatch(in: s, range: NSRange(location: 0, length: (s as NSString).length)) else { i += 1; continue }
            let open = m.range(at: 1).location != NSNotFound
            let tagLength = open ? 14 : 9
            var close: NSRange?
            var j = i + 1
            var depth = 0
            while j < all.count {
                let t = ns.substring(with: all[j]).trimmingCharacters(in: .whitespaces).lowercased()
                if t.hasPrefix("<details") { depth += 1 }
                if t == "</details>" { if depth == 0 { close = all[j]; break }; depth -= 1 }
                j += 1
            }
            let bodyStart = min(NSMaxRange(l) + 1, ns.length)
            let bodyEnd = close.map { max(bodyStart, $0.location - 1) } ?? ns.length
            let end = close.map(NSMaxRange) ?? ns.length
            out.append(Toggle(range: NSRange(location: l.location, length: end - l.location),
                              tag: NSRange(location: l.location, length: tagLength), head: l,
                              title: NSRange(location: l.location + m.range(at: 2).location, length: m.range(at: 2).length),
                              body: NSRange(location: bodyStart, length: max(0, bodyEnd - bodyStart)), close: close, isOpen: open))
            i += 1
        }
        return out
    }

    /// Opens or closes the section whose first line holds `location`; nil when there is none.
    public static func setToggle(_ text: String, at location: Int, open: Bool? = nil) -> String? {
        guard let t = toggles(in: text).first(where: { location >= $0.head.location && location <= NSMaxRange($0.head) }) else { return nil }
        let now = open ?? !t.isOpen
        guard now != t.isOpen else { return text }
        return (text as NSString).replacingCharacters(in: t.tag, with: now ? "<details open>" : "<details>")
    }

    /// Return in a section's title goes into its body (opening it), below the blank line
    /// GitHub needs after the title.
    public static func toggleNewline(_ text: String, caret: Int) -> MarkdownEdit? {
        guard let t = toggles(in: text).first(where: { caret >= $0.title.location && caret <= NSMaxRange($0.title) }) else { return nil }
        var out = text as NSString
        var shift = 0
        if !t.isOpen { out = out.replacingCharacters(in: t.tag, with: "<details open>") as NSString; shift = 5 }
        let bodyStart = t.body.location + shift
        // Make sure there is a blank line and a line to type on.
        let body = out.substring(with: NSRange(location: min(bodyStart, out.length), length: max(0, min(t.body.length, out.length - bodyStart))))
        let lines = body.components(separatedBy: "\n")
        if lines.count >= 2, lines[0].isEmpty {
            return MarkdownEdit(out as String, NSRange(location: bodyStart + 1, length: 0))
        }
        out = out.replacingCharacters(in: NSRange(location: bodyStart, length: 0), with: "\n\n") as NSString
        return MarkdownEdit(out as String, NSRange(location: bodyStart + 1, length: 0))
    }

    /// ⌘↩ in a section: a fresh line after its `</details>`.
    public static func exitToggle(_ text: String, caret: Int) -> MarkdownEdit? {
        guard let t = toggles(in: text).first(where: { caret >= $0.range.location && caret <= NSMaxRange($0.range) }), let close = t.close else { return nil }
        let ns = text as NSString
        let after = NSMaxRange(close)
        if after < ns.length {
            let next = ns.substring(with: ns.lineRange(for: NSRange(location: after + 1, length: 0))).trimmingCharacters(in: .newlines)
            if next.isEmpty { return MarkdownEdit(text, NSRange(location: after + 1, length: 0)) }
        }
        let out = ns.replacingCharacters(in: NSRange(location: after, length: 0), with: "\n")
        return MarkdownEdit(out, NSRange(location: after + 1, length: 0))
    }

    // MARK: Callouts

    public enum CalloutKind: String, CaseIterable, Sendable {
        case note = "NOTE", tip = "TIP", important = "IMPORTANT", warning = "WARNING", caution = "CAUTION"

        public var defaultColor: String {
            switch self {
            case .note: "blue"
            case .tip: "green"
            case .important: "purple"
            case .warning: "yellow"
            case .caution: "red"
            }
        }

        public var defaultIcon: String {
            switch self {
            case .note: "ℹ️"
            case .tip: "💡"
            case .important: "❗"
            case .warning: "⚠️"
            case .caution: "🛑"
            }
        }

        /// The kind GitHub shows a colour as, so a pink callout still reads as an alert there.
        public static func closest(to color: String) -> CalloutKind {
            switch color {
            case "green", "teal": .tip
            case "purple", "pink": .important
            case "yellow", "orange": .warning
            case "red": .caution
            default: .note
            }
        }
    }

    /// The colours a callout offers; any `#rrggbb` also works.
    public static let calloutColors = ["gray", "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple"]

    public struct Callout: Equatable, Sendable {
        /// From the style comment (or the marker line) to the last quoted line.
        public var range: NSRange
        /// The `<!-- callout … -->` line, when there is one.
        public var meta: NSRange?
        /// The `> [!NOTE]` line.
        public var marker: NSRange
        /// The quoted lines after the marker.
        public var body: [NSRange]
        public var kind: CalloutKind
        public var color: String
        public var icon: String
    }

    private static let calloutMarker = try! NSRegularExpression(pattern: #"^> ?\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\][ \t]*$"#, options: [.caseInsensitive])
    private static let calloutMeta = try! NSRegularExpression(pattern: #"^<!-- callout((?: [a-z]+=\S+)*) -->[ \t]*$"#)

    static func metaValues(_ s: String) -> [String: String] {
        guard let m = calloutMeta.firstMatch(in: s, range: NSRange(location: 0, length: (s as NSString).length)) else { return [:] }
        var out: [String: String] = [:]
        for pair in (s as NSString).substring(with: m.range(at: 1)).split(separator: " ") {
            let kv = pair.split(separator: "=", maxSplits: 1).map(String.init)
            if kv.count == 2 { out[kv[0]] = kv[1] }
        }
        return out
    }

    public static func callouts(in text: String) -> [Callout] {
        let ns = text as NSString
        let all = lines(ns)
        let code = fences(in: text)
        var out: [Callout] = []
        for (i, l) in all.enumerated() {
            let s = ns.substring(with: l)
            guard !inCode(code, l, ns.length),
                  let m = calloutMarker.firstMatch(in: s, range: NSRange(location: 0, length: (s as NSString).length)),
                  let kind = CalloutKind(rawValue: (s as NSString).substring(with: m.range(at: 1)).uppercased()) else { continue }
            var meta: NSRange?
            var values: [String: String] = [:]
            if i > 0 {
                let prev = ns.substring(with: all[i - 1])
                let v = metaValues(prev)
                if calloutMeta.firstMatch(in: prev, range: NSRange(location: 0, length: (prev as NSString).length)) != nil { meta = all[i - 1]; values = v }
            }
            var body: [NSRange] = []
            var j = i + 1
            while j < all.count {
                let s = ns.substring(with: all[j])
                guard s.hasPrefix(">"), calloutMarker.firstMatch(in: s, range: NSRange(location: 0, length: (s as NSString).length)) == nil else { break }
                body.append(all[j]); j += 1
            }
            let start = meta?.location ?? l.location
            let end = NSMaxRange(body.last ?? l)
            out.append(Callout(range: NSRange(location: start, length: end - start), meta: meta, marker: l, body: body, kind: kind,
                               color: values["color"] ?? kind.defaultColor, icon: values["icon"] ?? kind.defaultIcon))
        }
        return out
    }

    /// Callouts that follow another one with only blank lines between them: the blank lines
    /// (which the editor collapses so the boxes sit as close as two paragraphs) and where each
    /// following callout starts (`Callout.range.location`).
    public static func calloutGaps(in text: String) -> (blankLines: [NSRange], following: Set<Int>) {
        let ns = text as NSString
        let all = callouts(in: text)
        let every = lines(ns)
        var blank: [NSRange] = [], following = Set<Int>()
        for (a, b) in zip(all, all.dropFirst()) {
            let start = NSMaxRange(a.range), end = b.range.location
            guard end >= start else { continue }
            let between = ns.substring(with: NSRange(location: start, length: end - start))
            guard between.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { continue }
            following.insert(end)
            blank += every.filter { $0.location > start && $0.location < end }
        }
        return (blank, following)
    }

    /// The callout lines for a new callout, with `body` as its first line.
    public static func calloutMarkdown(_ kind: CalloutKind = .note, body: String = "") -> String {
        "> [!\(kind.rawValue)]\n> " + body
    }

    /// Sets the colour and/or icon of the callout holding `location`. The alert kind follows
    /// the colour, so GitHub shows a similar alert; the exact colour and icon live in the comment
    /// line, which is dropped again when both are back to the kind's defaults.
    public static func styleCallout(_ text: String, at location: Int, color: String? = nil, icon: String? = nil) -> String? {
        guard let c = callouts(in: text).first(where: { location >= $0.range.location && location <= NSMaxRange($0.range) }) else { return nil }
        let newColor = color ?? c.color
        let newIcon = icon ?? c.icon
        let kind = color != nil ? CalloutKind.closest(to: newColor) : c.kind
        var parts: [String] = []
        if newColor != kind.defaultColor { parts.append("color=\(newColor)") }
        if newIcon != kind.defaultIcon { parts.append("icon=\(newIcon.replacingOccurrences(of: " ", with: ""))") }
        let metaLine = parts.isEmpty ? nil : "<!-- callout \(parts.joined(separator: " ")) -->"
        let ns = text as NSString
        let markerLine = "> [!\(kind.rawValue)]"
        // Replace from the meta (or marker) line to the end of the marker line.
        let from = c.meta?.location ?? c.marker.location
        let span = NSRange(location: from, length: NSMaxRange(c.marker) - from)
        return ns.replacingCharacters(in: span, with: (metaLine.map { $0 + "\n" } ?? "") + markerLine)
    }

    /// `styleCallout` keeping the caret on the same text.
    public static func styleCallout(_ text: String, selection: NSRange, color: String? = nil, icon: String? = nil) -> MarkdownEdit? {
        guard let c = callouts(in: text).first(where: { selection.location >= $0.range.location && selection.location <= NSMaxRange($0.range) }),
              let out = styleCallout(text, at: selection.location, color: color, icon: icon) else { return nil }
        let delta = (out as NSString).length - (text as NSString).length
        let moved = selection.location >= NSMaxRange(c.marker)
        return MarkdownEdit(out, NSRange(location: moved ? selection.location + delta : (c.meta?.location ?? c.marker.location), length: selection.length))
    }

    // MARK: Tables

    public enum Align: Equatable, Sendable { case none, left, center, right }

    public struct Table: Equatable, Sendable {
        /// From the header line to the end of the last row (of the delimiter line when there
        /// are no rows).
        public var range: NSRange
        /// Cell text, header first, every row as wide as the header.
        public var rows: [[String]]
        public var aligns: [Align]
        /// Each row's line (the delimiter line is not a row).
        public var rowLines: [NSRange]
        public var delimiter: NSRange
        /// Each cell's text range, trimmed (an empty cell is an empty range inside it).
        public var cells: [[NSRange]]
        /// Each cell's whole span between its pipes.
        public var spans: [[NSRange]]
    }

    private static let delimiterLine = try! NSRegularExpression(pattern: #"^\s*\|?\s*:?-{1,}:?\s*(\|\s*:?-{1,}:?\s*)*\|?\s*$"#)

    /// The pipe-separated pieces of a table line: each piece's whole span and its trimmed text.
    static func split(_ ns: NSString, _ line: NSRange) -> [(span: NSRange, text: NSRange)] {
        var pipes: [Int] = []
        var i = line.location
        var inCode = false
        while i < NSMaxRange(line) {
            let c = ns.character(at: i)
            if c == 0x60 { inCode.toggle() }
            if c == 0x7C, !inCode, !(i > line.location && ns.character(at: i - 1) == 0x5C) { pipes.append(i) }
            i += 1
        }
        let s = ns.substring(with: line)
        let lead = s.prefix { $0 == " " || $0 == "\t" }.count
        let trail = s.reversed().prefix { $0 == " " || $0 == "\t" }.count
        let firstChar = line.location + lead, lastChar = NSMaxRange(line) - trail - 1
        var bounds = pipes
        if bounds.first != firstChar { bounds.insert(line.location - 1, at: 0) }
        if bounds.last != lastChar || bounds.count == 1 { bounds.append(NSMaxRange(line)) }
        var out: [(NSRange, NSRange)] = []
        for k in 0..<(bounds.count - 1) {
            let a = bounds[k] + 1, b = bounds[k + 1]
            guard b >= a else { continue }
            var t0 = a, t1 = b
            while t0 < t1, ns.character(at: t0) == 0x20 || ns.character(at: t0) == 0x09 { t0 += 1 }
            while t1 > t0, ns.character(at: t1 - 1) == 0x20 || ns.character(at: t1 - 1) == 0x09 { t1 -= 1 }
            if t0 == t1 { t0 = min(b, a + (b - a > 0 ? 1 : 0)); t1 = t0 }
            out.append((NSRange(location: a, length: b - a), NSRange(location: t0, length: t1 - t0)))
        }
        return out
    }

    public static func tables(in text: String) -> [Table] {
        let ns = text as NSString
        let all = lines(ns)
        let code = fences(in: text)
        var out: [Table] = []
        var i = 0
        while i + 1 < all.count {
            let head = all[i], delim = all[i + 1]
            let hs = ns.substring(with: head), ds = ns.substring(with: delim)
            guard hs.contains("|"), ds.contains("-"), !inCode(code, head, ns.length),
                  delimiterLine.firstMatch(in: ds, range: NSRange(location: 0, length: (ds as NSString).length)) != nil else { i += 1; continue }
            let headCells = split(ns, head)
            let aligns: [Align] = split(ns, delim).map { p in
                let t = ns.substring(with: p.text)
                switch (t.hasPrefix(":"), t.hasSuffix(":")) {
                case (true, true): return .center
                case (true, false): return .left
                case (false, true): return .right
                default: return .none
                }
            }
            guard !headCells.isEmpty, aligns.count == headCells.count else { i += 1; continue }
            var rowLines = [head]
            var j = i + 2
            while j < all.count {
                let s = ns.substring(with: all[j])
                guard s.contains("|"), !s.trimmingCharacters(in: .whitespaces).isEmpty else { break }
                rowLines.append(all[j]); j += 1
            }
            let width = headCells.count
            var rows: [[String]] = [], cells: [[NSRange]] = [], spans: [[NSRange]] = []
            for l in rowLines {
                var pieces = split(ns, l)
                if pieces.count > width { pieces = Array(pieces.prefix(width)) }
                var r = pieces.map { ns.substring(with: $0.text) }
                var c = pieces.map(\.text), sp = pieces.map(\.span)
                while r.count < width { r.append(""); c.append(NSRange(location: NSMaxRange(l), length: 0)); sp.append(NSRange(location: NSMaxRange(l), length: 0)) }
                rows.append(r); cells.append(c); spans.append(sp)
            }
            // A header-only table still owns its delimiter line.
            let end = max(NSMaxRange(rowLines.last!), NSMaxRange(delim))
            out.append(Table(range: NSRange(location: head.location, length: end - head.location), rows: rows, aligns: aligns,
                             rowLines: rowLines, delimiter: delim, cells: cells, spans: spans))
            i = j
        }
        return out
    }

    /// The table, row and column at `location` (rows count from the header, 0).
    public static func table(in text: String, at location: Int) -> (table: Table, row: Int, col: Int)? {
        for t in tables(in: text) where location >= t.range.location && location <= NSMaxRange(t.range) {
            let row = t.rowLines.firstIndex { location >= $0.location && location <= NSMaxRange($0) }
            guard let row else { return (t, min(1, t.rows.count - 1), 0) } // on the delimiter line (the header when there are no rows)
            let col = t.spans[row].lastIndex { location >= $0.location } ?? 0
            return (t, row, col)
        }
        return nil
    }

    /// A table's Markdown, every column padded to its widest cell so the source lines up.
    public static func tableMarkdown(_ rows: [[String]], aligns: [Align]) -> String {
        let width = max(1, rows.map(\.count).max() ?? 1)
        let rows = rows.map { $0 + Array(repeating: "", count: max(0, width - $0.count)) }
        let aligns = aligns + Array(repeating: Align.none, count: max(0, width - aligns.count))
        let widths = (0..<width).map { c in max(3, rows.map { $0[c].count }.max() ?? 3) }
        func line(_ cells: [String]) -> String {
            "| " + cells.enumerated().map { $0.element + String(repeating: " ", count: widths[$0.offset] - $0.element.count) }.joined(separator: " | ") + " |"
        }
        let delim = "| " + (0..<width).map { c -> String in
            let w = widths[c]
            switch aligns[c] {
            case .none: return String(repeating: "-", count: w)
            case .left: return ":" + String(repeating: "-", count: w - 1)
            case .right: return String(repeating: "-", count: w - 1) + ":"
            case .center: return ":" + String(repeating: "-", count: w - 2) + ":"
            }
        }.joined(separator: " | ") + " |"
        var out = [line(rows[0]), delim]
        for r in rows.dropFirst() { out.append(line(r)) }
        return out.joined(separator: "\n")
    }

    /// Every table re-padded so its columns line up again (when editing ends).
    public static func tidyTables(_ text: String) -> String {
        var out = text as NSString
        for t in tables(in: text).reversed() {
            out = out.replacingCharacters(in: t.range, with: tableMarkdown(t.rows, aligns: t.aligns)) as NSString
        }
        return out as String
    }

    /// An empty table: a header row and `bodyRows` rows of `columns` columns.
    public static func emptyTable(columns: Int = 3, bodyRows: Int = 2) -> String {
        let header = (1...columns).map { "Column \($0)" }
        return tableMarkdown([header] + Array(repeating: Array(repeating: "", count: columns), count: bodyRows), aligns: [])
    }

    public enum TableEdit: Equatable, Sendable {
        case rowAbove, rowBelow, columnLeft, columnRight, deleteRow, deleteColumn, appendRow, appendColumn
        case sort(column: Int?, ascending: Bool)
    }

    /// A table change at the caret's cell: rows and columns inserted anywhere, appended or
    /// removed, or the rows sorted by a column (the caret's when `column` is nil; the header
    /// stays on top; numbers sort as numbers). The caret lands in the cell the change made.
    public static func editTable(_ text: String, selection: NSRange, _ edit: TableEdit) -> MarkdownEdit? {
        guard let (t, row, col) = table(in: text, at: selection.location) else { return nil }
        var rows = t.rows, aligns = t.aligns
        let width = rows[0].count
        var target = (row: row, col: col)
        switch edit {
        case .rowAbove:
            let at = max(1, row)
            rows.insert(Array(repeating: "", count: width), at: at); target = (at, col)
        case .rowBelow:
            let at = row + 1
            rows.insert(Array(repeating: "", count: width), at: at); target = (at, col)
        case .appendRow:
            rows.append(Array(repeating: "", count: width)); target = (rows.count - 1, 0)
        case .columnLeft, .columnRight, .appendColumn:
            let at = edit == .columnLeft ? col : edit == .columnRight ? col + 1 : width
            for i in rows.indices { rows[i].insert(i == 0 ? "Column \(width + 1)" : "", at: at) }
            aligns.insert(.none, at: min(at, aligns.count)); target = (row, at)
        case .deleteRow:
            guard row > 0 else { return nil }
            rows.remove(at: row); target = (min(row, rows.count - 1), col)
        case .deleteColumn:
            guard width > 1 else { return nil }
            for i in rows.indices { rows[i].remove(at: col) }
            if col < aligns.count { aligns.remove(at: col) }
            target = (row, min(col, width - 2))
        case .sort(let column, let ascending):
            let c = min(column ?? col, width - 1)
            let body = rows.dropFirst().enumerated().sorted { a, b in
                let x = a.element[c], y = b.element[c]
                if x.isEmpty != y.isEmpty { return !x.isEmpty } // empty cells last
                let order = x.localizedStandardCompare(y)
                if order == .orderedSame { return a.offset < b.offset }
                return ascending ? order == .orderedAscending : order == .orderedDescending
            }.map(\.element)
            rows = [rows[0]] + body
            target = (row, c)
        }
        let md = tableMarkdown(rows, aligns: aligns)
        let out = (text as NSString).replacingCharacters(in: t.range, with: md)
        return MarkdownEdit(out, cellSelection(out, tableAt: t.range.location, row: target.row, col: target.col))
    }

    /// The text of a cell (selected), or the caret inside an empty one.
    static func cellSelection(_ text: String, tableAt location: Int, row: Int, col: Int) -> NSRange {
        guard let t = tables(in: text).first(where: { $0.range.location == location }),
              t.cells.indices.contains(row), t.cells[row].indices.contains(col) else { return NSRange(location: location, length: 0) }
        return t.cells[row][col]
    }

    /// Tab and Shift-Tab in a table: the next or previous cell, a new row after the last cell.
    /// The table is tidied (padded) on the way. Nil outside tables.
    public static func nextCell(_ text: String, selection: NSRange, backward: Bool) -> MarkdownEdit? {
        guard let (t, row, col) = table(in: text, at: selection.location) else { return nil }
        let width = t.rows[0].count
        var rows = t.rows
        var r = row, c = col
        if backward {
            if c > 0 { c -= 1 } else if r > 0 { r -= 1; c = width - 1 } else { return MarkdownEdit(text, selection) }
        } else {
            if c < width - 1 { c += 1 } else { r += 1; c = 0 }
            if r >= rows.count { rows.append(Array(repeating: "", count: width)) }
        }
        let md = tableMarkdown(rows, aligns: t.aligns)
        let out = (text as NSString).replacingCharacters(in: t.range, with: md)
        return MarkdownEdit(out, cellSelection(out, tableAt: t.range.location, row: r, col: c))
    }

    /// Return in a table: the same column one row down, adding a row after the last. Return
    /// in an empty last row removes it and leaves the table, as an empty list item ends a list.
    public static func tableNewline(_ text: String, caret: Int) -> MarkdownEdit? {
        guard let (t, row, col) = table(in: text, at: caret) else { return nil }
        if row == t.rows.count - 1, row > 1, t.rows[row].allSatisfy({ $0.isEmpty }) {
            let md = tableMarkdown(Array(t.rows.dropLast()), aligns: t.aligns)
            return exitTable(text, t, replacement: md)
        }
        var rows = t.rows
        let r = row + 1
        if r >= rows.count { rows.append(Array(repeating: "", count: rows[0].count)) }
        let md = tableMarkdown(rows, aligns: t.aligns)
        let out = (text as NSString).replacingCharacters(in: t.range, with: md)
        let sel = cellSelection(out, tableAt: t.range.location, row: r, col: col)
        return MarkdownEdit(out, NSRange(location: NSMaxRange(sel), length: 0))
    }

    /// ⌘↩ in a table: a fresh line after it.
    public static func exitTable(_ text: String, caret: Int) -> MarkdownEdit? {
        guard let (t, _, _) = table(in: text, at: caret) else { return nil }
        return exitTable(text, t, replacement: tableMarkdown(t.rows, aligns: t.aligns))
    }

    static func exitTable(_ text: String, _ t: Table, replacement md: String) -> MarkdownEdit {
        let ns = text as NSString
        let after = NSMaxRange(t.range)
        let next = after < ns.length ? ns.substring(with: ns.lineRange(for: NSRange(location: min(after + 1, ns.length), length: 0))).trimmingCharacters(in: .whitespacesAndNewlines) : nil
        // A blank line ends a table on GitHub; the caret goes to a fresh line below it.
        let tail = next?.isEmpty == true ? "\n" : "\n\n"
        let out = ns.replacingCharacters(in: t.range, with: md + tail) as NSString
        let caret = t.range.location + (md as NSString).length + 2
        return MarkdownEdit(out as String, NSRange(location: min(caret, out.length), length: 0))
    }

    /// The cell at `location`, for ⌘-click picking several cells at once.
    public static func cellRange(_ text: String, at location: Int) -> NSRange? {
        guard let (t, row, col) = table(in: text, at: location), t.cells.indices.contains(row) else { return nil }
        return t.cells[row][col]
    }

    /// Tab-separated text (a spreadsheet copy) as a table, the first line as its header. Only
    /// a real grid counts: at least two lines, every line with the same number (two or more) of
    /// tab-separated cells, and no line starting with a tab (that is indented code or text).
    /// Nil otherwise, so the text pastes as it is.
    public static func tableFromTSV(_ s: String) -> String? {
        let lines = s.replacingOccurrences(of: "\r\n", with: "\n").components(separatedBy: "\n")
            .filter { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
        guard lines.count >= 2, !lines.contains(where: { $0.hasPrefix("\t") }) else { return nil }
        let rows = lines.map { $0.components(separatedBy: "\t").map { $0.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: "|", with: "\\|") } }
        guard let width = rows.first?.count, width >= 2, rows.allSatisfy({ $0.count == width }) else { return nil }
        return tableMarkdown(rows, aligns: [])
    }

    /// Inserts a block on lines of its own at the selection: a blank line before it when the
    /// caret sits in text, and the caret placed at `caretOffset` inside the block.
    public static func insertBlock(_ text: String, selection: NSRange, block: String, caret caretOffset: Int? = nil, select length: Int = 0) -> MarkdownEdit {
        var ns = text as NSString
        var selection = selection
        // Never inside a table: after it, on a line of its own.
        if let (t, _, _) = table(in: text, at: selection.location) {
            let e = exitTable(text, t, replacement: ns.substring(with: t.range))
            ns = e.text as NSString
            selection = e.selection
        }
        let line = ns.lineRange(for: NSRange(location: selection.location, length: 0))
        let lineText = ns.substring(with: line).trimmingCharacters(in: .newlines)
        let empty = lineText.trimmingCharacters(in: .whitespaces).isEmpty && selection.length == 0
        var at = selection
        var before = ""
        // A table or quote right above would swallow a block that starts the same way.
        if line.location > 0 {
            let prev = ns.substring(with: ns.lineRange(for: NSRange(location: line.location - 1, length: 0)))
            if (block.hasPrefix("|") && table(in: ns as String, at: line.location - 1) != nil) || (block.hasPrefix(">") && prev.hasPrefix(">")) { before = "\n" }
        }
        if empty {
            at = NSRange(location: line.location, length: (lineText as NSString).length)
        } else if selection.location > line.location {
            before += "\n"
        }
        let afterNeeded = NSMaxRange(at) < ns.length && ns.character(at: NSMaxRange(at)) != 0x0A
        let insert = before + block + (afterNeeded ? "\n" : "")
        let out = ns.replacingCharacters(in: at, with: insert)
        let caret = at.location + (before as NSString).length + (caretOffset ?? (block as NSString).length)
        return MarkdownEdit(out, NSRange(location: caret, length: length))
    }

    /// Pastes a spreadsheet copy as a table on its own lines; the caret goes to the first
    /// cell after the header. Nil when the text is not a grid (`tableFromTSV`).
    public static func pasteTSV(_ text: String, selection: NSRange, pasted: String) -> MarkdownEdit? {
        guard let md = tableFromTSV(pasted) else { return nil }
        let e = insertBlock(text, selection: selection, block: md)
        let start = e.selection.location - (md as NSString).length
        let sel = cellSelection(e.text, tableAt: start, row: min(1, md.components(separatedBy: "\n").count - 2), col: 0)
        return MarkdownEdit(e.text, sel)
    }

    /// Whether `location` sits in code: inside a fenced block (after the start of its opening
    /// line, up to its closing line) or inside an inline code span on its line (an unclosed
    /// run of backticks before it). Pastes there stay literal.
    public static func inCode(_ text: String, at location: Int) -> Bool {
        let ns = text as NSString
        let loc = min(max(0, location), ns.length)
        if fences(in: text).contains(where: { loc > $0.open.location && loc <= ($0.close?.location ?? ns.length) }) { return true }
        let line = ns.lineRange(for: NSRange(location: loc, length: 0))
        var open: Int?, run = 0, escaped = false
        func endRun() {
            guard run > 0 else { return }
            if open == nil { open = run } else if open == run { open = nil }
            run = 0
        }
        for i in line.location..<loc {
            let c = ns.character(at: i)
            if c == 0x60, !escaped { run += 1 } else { endRun() }
            escaped = c == 0x5C && !escaped
        }
        endRun()
        return open != nil
    }

    /// What a paste at the selection means.
    public enum PasteMeaning: Equatable, Sendable {
        /// Insert the text as it is.
        case literal
        /// A spreadsheet copy, as a table (the edit to apply).
        case table(MarkdownEdit)
        /// An issue key or address, as a mention of that issue.
        case mention(MentionObject)
        /// A supported address alone, put on its own line with the preview-or-link choice.
        case embed(String)
    }

    /// The one decision for pasted text (EDIT-24, EDIT-11, EDIT-20): inside code everything is
    /// literal; a grid of tab-separated cells becomes a table; an issue key `mention` knows
    /// becomes a mention and a supported address a preview (both only with nothing selected).
    public static func pasteMeaning(_ text: String, selection: NSRange, pasted: String,
                                    mention: (String) -> MentionObject? = { _ in nil }) -> PasteMeaning {
        if inCode(text, at: selection.location) { return .literal }
        if let e = pasteTSV(text, selection: selection, pasted: pasted) { return .table(e) }
        guard selection.length == 0 else { return .literal }
        if let m = mention(pasted) { return .mention(m) }
        let url = pasted.trimmingCharacters(in: .whitespacesAndNewlines)
        if EmbedProvider.of(url) != nil { return .embed(url) }
        return .literal
    }

    /// `toggleWrap` over several selected ranges at once (cells picked with ⌘-click).
    public static func toggleWrap(_ text: String, selections: [NSRange], open: String, close: String) -> (text: String, selections: [NSRange]) {
        var out = text
        var result: [NSRange] = []
        for r in selections.sorted(by: { $0.location > $1.location }) where r.length > 0 {
            let e = MarkdownEditing.toggleWrap(out, selection: r, open: open, close: close)
            let delta = (e.text as NSString).length - (out as NSString).length
            result = result.map { NSRange(location: $0.location + delta, length: $0.length) }
            result.insert(e.selection, at: 0)
            out = e.text
        }
        return (out, result)
    }

    // MARK: Highlight

    /// Highlighted text is stored as `<mark>…</mark>`, which GitHub also shows highlighted.
    public static let highlight = (open: "<mark>", close: "</mark>")

    // MARK: Dates

    static func posix(_ format: String, _ calendar: Calendar) -> DateFormatter {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.calendar = calendar
        f.timeZone = calendar.timeZone
        f.dateFormat = format
        return f
    }

    /// A date chip's Markdown: the day spelled out, linking to the day.
    public static func dateLink(_ date: Date, calendar: Calendar = .current) -> String {
        "[\(posix("MMM d, yyyy", calendar).string(from: date))](\(datePrefix)\(posix("yyyy-MM-dd", calendar).string(from: date)))"
    }

    public static let datePrefix = "tangent://date/"

    /// The days an `@` query names: "today", "yesterday", an ISO day (past ones too), or any
    /// phrase `NaturalTime` understands ("tomorrow", "next friday", "dec 24").
    public static func dates(matching query: String, now: Date = Date(), calendar: Calendar = .current) -> [Date] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return [] }
        if "today".hasPrefix(q), q.count >= 3 { return [now] }
        if "yesterday".hasPrefix(q), q.count >= 4, let d = calendar.date(byAdding: .day, value: -1, to: now) { return [d] }
        if let d = posix("yyyy-MM-dd", calendar).date(from: q) { return [d] }
        if let d = NaturalTime.parse(q, now: now, calendar: calendar) { return [d] }
        return []
    }

    /// Replaces the typed `@query` with a date chip and a space.
    public static func insertDate(_ text: String, range: NSRange, date: Date, calendar: Calendar = .current) -> MarkdownEdit {
        let insert = dateLink(date, calendar: calendar) + " "
        let out = (text as NSString).replacingCharacters(in: range, with: insert)
        return MarkdownEdit(out, NSRange(location: range.location + (insert as NSString).length, length: 0))
    }

    // MARK: Object mentions

    /// An issue, project or pull request offered after `@`.
    public struct MentionObject: Hashable, Sendable {
        public enum Kind: String, Sendable { case issue, project, pullRequest }
        public var kind: Kind
        /// What the chip reads ("TNG-12 Login fails").
        public var label: String
        /// The secondary text in the menu.
        public var detail: String
        public var url: String

        public init(kind: Kind, label: String, detail: String, url: String) {
            self.kind = kind; self.label = label; self.detail = detail; self.url = url
        }

        /// The Markdown link the editor writes.
        public var markdown: String {
            let clean = label.replacingOccurrences(of: "[", with: "(").replacingOccurrences(of: "]", with: ")").replacingOccurrences(of: "\n", with: " ")
            return "[\(clean)](\(url))"
        }
    }

    /// Replaces a typed `@query` (or a selection) with an object mention and a space.
    public static func insertMention(_ text: String, range: NSRange, _ object: MentionObject) -> MarkdownEdit {
        let insert = object.markdown + " "
        let out = (text as NSString).replacingCharacters(in: range, with: insert)
        return MarkdownEdit(out, NSRange(location: range.location + (insert as NSString).length, length: 0))
    }

    /// The issue key in pasted text: `TNG-12` alone, or an address ending in `/issue/TNG-12`.
    public static func pastedIssueKey(_ s: String) -> String? {
        let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
        let key = #"[A-Za-z][A-Za-z0-9]{0,6}-[0-9]{1,7}"#
        if t.range(of: "^\(key)$", options: .regularExpression) != nil { return t.uppercased() }
        if let r = t.range(of: "/issue/(\(key))(/[^\\s]*)?$", options: .regularExpression) {
            let tail = String(t[r]).dropFirst("/issue/".count)
            return String(tail.split(separator: "/").first ?? Substring(tail)).uppercased()
        }
        return nil
    }

    // MARK: Chips

    /// A link the editor shows as a chip: its label only, the brackets and address hidden.
    public struct ChipLink: Equatable, Sendable {
        public enum Kind: String, Sendable { case person, date, issue, project, page, pullRequest }
        public var kind: Kind
        /// The whole Markdown link or imported issue reference.
        public var range: NSRange
        public var label: NSRange
        public var url: String
        /// The syntax around the label that takes no room.
        public var hidden: [NSRange]
    }

    private static let chipLink = try! NSRegularExpression(pattern: #"\[([^\]\n]+)\]\((tangent://(user|date|issue|project|document)/[^)\s]+)\)"#)

    // Linear serializes mentions as self-closing tags. Only accept its issue
    // address with the same key as the label. Keep the source and UTF-16 offsets
    // intact for two-way sync, editing and inline comments.
    private static let linearIssueTag = try! NSRegularExpression(pattern: #"<issue[ \t]+id="([0-9a-fA-F-]{36})"[ \t]+label="([A-Za-z][A-Za-z0-9_]*-[0-9]+)"[ \t]+href="(https://linear\.app/[\w-]+/issue/\2(?:/[^"\s<>]*)?)"[ \t]*/>"#)

    /// Object mentions outside code, each with the ranges to hide.
    public static func chipLinks(in text: String) -> [ChipLink] {
        let ns = text as NSString
        let code = fences(in: text)
        var spans: [NSRange] = []
        if let re = try? NSRegularExpression(pattern: #"`[^`\n]+`"#) { spans = re.matches(in: text, range: NSRange(location: 0, length: ns.length)).map(\.range) }
        let kinds: [String: ChipLink.Kind] = ["user": .person, "date": .date, "issue": .issue, "project": .project, "document": .page]
        let all = NSRange(location: 0, length: ns.length)
        let chips: [ChipLink] = chipLink.matches(in: text, range: all).compactMap { m in
            guard !inCode(code, m.range, ns.length), !spans.contains(where: { NSIntersectionRange($0, m.range).length > 0 }),
                  let kind = kinds[ns.substring(with: m.range(at: 3))] else { return nil }
            let label = m.range(at: 1)
            let open = NSRange(location: m.range.location, length: 1)
            let tail = NSRange(location: NSMaxRange(label), length: NSMaxRange(m.range) - NSMaxRange(label))
            return ChipLink(kind: kind, range: m.range, label: label, url: ns.substring(with: m.range(at: 2)), hidden: [open, tail])
        }
        guard text.contains("<issue") else { return chips }
        let imported: [ChipLink] = linearIssueTag.matches(in: text, range: all).compactMap { m in
            guard !inCode(code, m.range, ns.length),
                  !spans.contains(where: { NSIntersectionRange($0, m.range).length > 0 }),
                  UUID(uuidString: ns.substring(with: m.range(at: 1))) != nil else { return nil }
            let label = m.range(at: 2)
            let prefix = NSRange(location: m.range.location, length: label.location - m.range.location)
            let suffix = NSRange(location: NSMaxRange(label), length: NSMaxRange(m.range) - NSMaxRange(label))
            return ChipLink(kind: .issue, range: m.range, label: label, url: ns.substring(with: m.range(at: 3)), hidden: [prefix, suffix])
        }
        return (chips + imported).sorted { $0.range.location < $1.range.location }
    }

    private static let issueAddressLink = try! NSRegularExpression(pattern: #"\[([^\]\n]+)\]\((https?://[^)\s]*/issue/[A-Za-z][A-Za-z0-9]{0,6}-[0-9]{1,7}(?:/[^)\s]*)?)\)"#)

    /// Issue, project and page mentions the editor draws with their live title
    /// (`Workspace.mentionDisplay`): the `tangent://` chips of `chipLinks`, and links to an issue's
    /// address (`…/issue/KEY-1/slug`). The Markdown is never rewritten; the label in it is the
    /// fallback when the object is unknown.
    public static func mentionChips(in text: String) -> [ChipLink] {
        let ns = text as NSString
        let code = fences(in: text)
        var spans: [NSRange] = []
        if let re = try? NSRegularExpression(pattern: #"`[^`\n]+`"#) { spans = re.matches(in: text, range: NSRange(location: 0, length: ns.length)).map(\.range) }
        let addresses: [ChipLink] = issueAddressLink.matches(in: text, range: NSRange(location: 0, length: ns.length)).compactMap { m in
            guard !inCode(code, m.range, ns.length), !spans.contains(where: { NSIntersectionRange($0, m.range).length > 0 }) else { return nil }
            let label = m.range(at: 1)
            let open = NSRange(location: m.range.location, length: 1)
            let tail = NSRange(location: NSMaxRange(label), length: NSMaxRange(m.range) - NSMaxRange(label))
            return ChipLink(kind: .issue, range: m.range, label: label, url: ns.substring(with: m.range(at: 2)), hidden: [open, tail])
        }
        let pulls: [ChipLink] = pullRequestLink.matches(in: text, range: NSRange(location: 0, length: ns.length)).compactMap { m in
            guard !inCode(code, m.range, ns.length), !spans.contains(where: { NSIntersectionRange($0, m.range).length > 0 }) else { return nil }
            let label = m.range(at: 1)
            let open = NSRange(location: m.range.location, length: 1)
            let tail = NSRange(location: NSMaxRange(label), length: NSMaxRange(m.range) - NSMaxRange(label))
            return ChipLink(kind: .pullRequest, range: m.range, label: label, url: ns.substring(with: m.range(at: 2)), hidden: [open, tail])
        }
        // An imported tag can refer to a different workspace with the same
        // issue key. Keep its explicit label and URL instead of a local title.
        let local = chipLinks(in: text).filter { $0.url.hasPrefix("tangent://") && [.issue, .project, .page].contains($0.kind) }
        return (local + addresses + pulls).sorted { $0.range.location < $1.range.location }
    }

    /// A pull request (or GitLab merge request) mention as `@` writes it: `[#42 Title](…/pull/42)`.
    /// Links into one (`…/pull/42/files`) are ordinary links.
    private static let pullRequestLink = try! NSRegularExpression(pattern: #"\[([#!][0-9]+[^\]\n]*)\]\((https?://[^)\s]+?/(?:pull|-/merge_requests)/[0-9]+/?(?:#[^)\s]*)?)\)"#)

    /// The chip a Delete key takes whole: the one just before the caret (backward) or just after
    /// it (forward), so its hidden Markdown is never cut in half.
    public static func chipDeletion(at caret: Int, chips: [NSRange], backward: Bool) -> NSRange? {
        chips.first { backward ? NSMaxRange($0) == caret : $0.location == caret }
    }

    /// Where the caret may stop near live chips: never inside one, because its stored label is
    /// hidden there. Moving from one edge lands on the other; a click or a jump inside goes to
    /// the nearer edge. `from` is where the caret was (nil for a click).
    public static func snapCaret(_ proposed: Int, chips: [NSRange], from previous: Int?) -> Int {
        guard let r = chips.first(where: { proposed > $0.location && proposed < NSMaxRange($0) }) else { return proposed }
        let start = r.location, end = NSMaxRange(r)
        if let previous {
            if previous <= start { return end }
            if previous >= end { return start }
        }
        return proposed - start <= end - proposed ? start : end
    }

    // MARK: Video time codes

    private static let timeCode = try! NSRegularExpression(pattern: #"(?<![\w:./\[#=])(?:(\d{1,2}):)?([0-5]?\d):([0-5]\d)(?![\w:])"#)

    /// Time codes (`0:42`, `1:02:03`) in text, outside code and outside link addresses.
    public static func timeCodes(in text: String) -> [(range: NSRange, seconds: Int)] {
        let ns = text as NSString
        let code = fences(in: text)
        var links: [NSRange] = []
        if let re = try? NSRegularExpression(pattern: #"\]\([^)\s]*\)|`[^`\n]*`"#) {
            links = re.matches(in: text, range: NSRange(location: 0, length: ns.length)).map(\.range)
        }
        return timeCode.matches(in: text, range: NSRange(location: 0, length: ns.length)).compactMap { m in
            guard !inCode(code, m.range, ns.length), !links.contains(where: { NSIntersectionRange($0, m.range).length > 0 }) else { return nil }
            let h = m.range(at: 1).location == NSNotFound ? 0 : Int(ns.substring(with: m.range(at: 1))) ?? 0
            let mm = Int(ns.substring(with: m.range(at: 2))) ?? 0, s = Int(ns.substring(with: m.range(at: 3))) ?? 0
            return (m.range, h * 3600 + mm * 60 + s)
        }
    }

    public static func timeLabel(_ seconds: Int) -> String {
        let s = max(0, seconds)
        return s >= 3600 ? String(format: "%d:%02d:%02d", s / 3600, s % 3600 / 60, s % 60) : String(format: "%d:%02d", s / 60, s % 60)
    }

    /// A link that starts the video at `seconds`: `[1:02](<url>#t=62)`.
    public static func timeLink(url: String, seconds: Int) -> String {
        "[\(timeLabel(seconds))](\(withoutTime(url))#t=\(max(0, seconds)))"
    }

    /// Where an address asks playback to start: `#t=62`, `?t=62`, `t=1m2s`, `t=1:02`.
    public static func startTime(of url: String) -> Int? {
        guard let r = url.range(of: #"[#?&]t=([0-9hms:.]+)"#, options: .regularExpression) else { return nil }
        let v = String(url[r].drop { $0 != "=" }.dropFirst())
        if v.contains(":") {
            let parts = v.split(separator: ":").compactMap { Int($0) }
            return parts.reduce(0) { $0 * 60 + $1 }
        }
        if v.contains("h") || v.contains("m") || v.contains("s") {
            var total = 0, n = 0
            for ch in v {
                if let d = ch.wholeNumberValue { n = n * 10 + d; continue }
                total += n * (ch == "h" ? 3600 : ch == "m" ? 60 : 1); n = 0
            }
            return total + n
        }
        return Double(v).map { Int($0) }
    }

    public static func withoutTime(_ url: String) -> String {
        url.replacingOccurrences(of: #"#t=[0-9hms:.]+$"#, with: "", options: .regularExpression)
    }

    // MARK: Link embeds

    public enum EmbedProvider: String, CaseIterable, Sendable {
        case youtube, vimeo, loom, figma, github, googleDocs, miro, codepen, descript, tella, doop

        /// How it is drawn, always from the server's `/api/embeds` (`RichEmbed`), never from
        /// anything the viewer's app fetched (EDIT-17): a snapshot (Figma, Doop), a video poster
        /// (Loom, YouTube, Vimeo, Descript, Tella), a live frame (Miro, CodePen) or the page's own
        /// card (GitHub, Google Docs).
        public var rich: RichEmbedKind? {
            switch self {
            case .figma, .doop: .design
            case .youtube, .vimeo, .loom, .descript, .tella: .video
            case .miro, .codepen: .frame
            case .github, .googleDocs: .link
            }
        }

        public var title: String {
            switch self {
            case .youtube: "YouTube"
            case .vimeo: "Vimeo"
            case .loom: "Loom"
            case .figma: "Figma"
            case .github: "GitHub"
            case .googleDocs: "Google Docs"
            case .miro: "Miro"
            case .codepen: "CodePen"
            case .descript: "Descript"
            case .tella: "Tella"
            case .doop: "Doop"
            }
        }

        public static func of(_ url: String) -> EmbedProvider? { of(url, doopHosts: DoopLinks.hosts) }

        /// The provider with these Doop servers (`DoopLinks`): a canvas or frame link on one of
        /// them is Doop's, whatever else its host looks like.
        public static func of(_ url: String, doopHosts: [String]) -> EmbedProvider? {
            if MarkdownEditing.isURL(url), let u = URL(string: url.trimmingCharacters(in: .whitespaces)), DoopLinks.isDoopServer(u, hosts: doopHosts) {
                return DoopLinks.isCanvasLink(url, hosts: doopHosts) ? .doop : nil
            }
            guard MarkdownEditing.isURL(url), let u = URL(string: url.trimmingCharacters(in: .whitespaces)),
                  let host = u.host?.lowercased().replacingOccurrences(of: "www.", with: "") else { return nil }
            let path = u.path
            switch host {
            case "youtube.com", "m.youtube.com": return path == "/watch" || path.hasPrefix("/shorts/") || path.hasPrefix("/embed/") ? .youtube : nil
            case "youtu.be": return path.count > 1 ? .youtube : nil
            case "vimeo.com", "player.vimeo.com": return path.split(separator: "/").contains { $0.count >= 3 && $0.allSatisfy(\.isNumber) } ? .vimeo : nil
            case "loom.com": return path.hasPrefix("/share/") || path.hasPrefix("/embed/") ? .loom : nil
            case "figma.com": return ["/file/", "/design/", "/proto/", "/board/"].contains { path.hasPrefix($0) } ? .figma : nil
            case "github.com":
                let reserved: Set<Substring> = ["settings", "orgs", "marketplace", "login", "sponsors", "notifications", "explore", "topics", "features", "pricing", "about"]
                let parts = path.split(separator: "/")
                return parts.count >= 2 && !reserved.contains(parts[0]) ? .github : nil
            case "docs.google.com": return path.contains("/d/") ? .googleDocs : nil
            case "miro.com": return path.hasPrefix("/app/board/") ? .miro : nil
            case "codepen.io": return path.contains("/pen/") ? .codepen : nil
            case "share.descript.com": return path.hasPrefix("/view/") && path.count > 6 ? .descript : nil
            case "tella.tv", "tella.com": return path.hasPrefix("/video/") && path.count > 7 ? .tella : nil
            default: return nil
            }
        }
    }

    public struct LinkEmbed: Equatable, Sendable {
        public var line: NSRange
        public var url: String
        public var provider: EmbedProvider
        /// The page title the author fetched when choosing the preview (`[Title](url)`), nil for
        /// a bare address. Viewers never fetch it themselves (EDIT-17).
        public var title: String?
    }

    private static let titledLink = try! NSRegularExpression(pattern: #"^\[((?:\\.|[^\]\\\n])+)\]\(([^)\s]+)\)$"#)

    /// `[label](url)` alone on a line: its label (unescaped) and address.
    static func titledLinkParts(_ s: String) -> (label: String, url: String)? {
        let ns = s as NSString
        guard let m = titledLink.firstMatch(in: s, range: NSRange(location: 0, length: ns.length)) else { return nil }
        let label = ns.substring(with: m.range(at: 1)).replacingOccurrences(of: #"\\(.)"#, with: "$1", options: .regularExpression)
        return (label, ns.substring(with: m.range(at: 2)))
    }

    /// Supported addresses standing alone on their line (outside code): shown as a preview card.
    /// A bare address is an untitled preview; `[Title](url)` with a title other than the address
    /// is a titled one; `[url](url)` is a plain link.
    public static func linkEmbeds(in text: String) -> [LinkEmbed] {
        let ns = text as NSString
        let code = fences(in: text)
        return lines(ns).compactMap { l in
            let s = ns.substring(with: l).trimmingCharacters(in: .whitespaces)
            guard !s.isEmpty, !inCode(code, l, ns.length) else { return nil }
            if let p = EmbedProvider.of(s) { return LinkEmbed(line: l, url: s, provider: p) }
            if let t = titledLinkParts(s), t.label != t.url, let p = EmbedProvider.of(t.url) {
                return LinkEmbed(line: l, url: t.url, provider: p, title: t.label)
            }
            return nil
        }
    }

    /// A pasted address at the selection. A supported one is first put on its own line as a
    /// preview; `range` is where the address ended up, for the embed-or-link choice.
    public static func pasteURL(_ text: String, selection: NSRange, url: String) -> (edit: MarkdownEdit, range: NSRange) {
        let ns = text as NSString
        guard EmbedProvider.of(url) != nil else {
            let out = ns.replacingCharacters(in: selection, with: url)
            let r = NSRange(location: selection.location, length: (url as NSString).length)
            return (MarkdownEdit(out, NSRange(location: NSMaxRange(r), length: 0)), r)
        }
        let e = insertBlock(text, selection: selection, block: url)
        let r = NSRange(location: e.selection.location - (url as NSString).length, length: (url as NSString).length)
        return (e, r)
    }

    /// The choice after pasting a supported address at `range`: keep the preview (nothing to
    /// change) or turn it into a plain link, `[url](url)`.
    public static func keepAsLink(_ text: String, range: NSRange) -> MarkdownEdit {
        let ns = text as NSString
        let picked = ns.substring(with: range)
        // A titled preview line keeps only its address.
        let url = titledLinkParts(picked.trimmingCharacters(in: .whitespaces))?.url ?? picked
        let md = "[\(url)](\(url))"
        let out = ns.replacingCharacters(in: range, with: md)
        return MarkdownEdit(out, NSRange(location: range.location + (md as NSString).length, length: 0))
    }

    /// The paste choice closed without "Show a preview" (Esc, or the caret moved on): the
    /// address stays a plain link. Nil when `range` no longer holds a supported
    /// address (it was edited away).
    public static func dismissEmbedChoice(_ text: String, range: NSRange) -> MarkdownEdit? {
        let ns = text as NSString
        guard NSMaxRange(range) <= ns.length, range.length > 0 else { return nil }
        let picked = ns.substring(with: range).trimmingCharacters(in: .whitespaces)
        guard EmbedProvider.of(picked) != nil else { return nil }
        return keepAsLink(text, range: range)
    }

    /// The other way round: a plain `[url](url)` link on its own line becomes a preview again.
    public static func makeEmbed(_ text: String, at location: Int) -> MarkdownEdit? {
        let ns = text as NSString
        let line = ns.lineRange(for: NSRange(location: location, length: 0))
        let s = ns.substring(with: line).trimmingCharacters(in: .whitespacesAndNewlines)
        guard let m = s.range(of: #"^\[([^\]]+)\]\(([^)\s]+)\)$"#, options: .regularExpression), m == s.startIndex..<s.endIndex else { return nil }
        let url = String(s[s.firstIndex(of: "(")!...].dropFirst().dropLast())
        guard EmbedProvider.of(url) != nil else { return nil }
        var r = line
        if NSMaxRange(r) > r.location, ns.character(at: NSMaxRange(r) - 1) == 0x0A { r.length -= 1 }
        let out = ns.replacingCharacters(in: r, with: url)
        return MarkdownEdit(out, NSRange(location: r.location + (url as NSString).length, length: 0))
    }

    // MARK: Sub-issues from content

    /// A line as plain words: list, checklist, heading and quote markers removed, and inline
    /// styling (`**`, `*`, `~~`, `` ` ``, `<u>`, `<mark>`, links) reduced to its text.
    public static func plainLine(_ line: String) -> String {
        plainInline(MarkdownEditing.stripPrefix(line)).trimmingCharacters(in: .whitespaces)
    }

    public static func plainInline(_ s: String) -> String {
        var t = s.replacingOccurrences(of: #"!?\[([^\]\n]*)\]\([^)\s]*\)"#, with: "$1", options: .regularExpression)
        t = t.replacingOccurrences(of: #"</?(mark|u)>"#, with: "", options: .regularExpression)
        t = t.replacingOccurrences(of: #"(\*\*|__|~~|`)"#, with: "", options: .regularExpression)
        t = t.replacingOccurrences(of: #"(?<![\w*])\*(?=\S)(.+?)(?<=\S)\*(?![\w*])"#, with: "$1", options: .regularExpression)
        return t
    }

    public struct ContentItem: Equatable, Sendable {
        /// The item's text after any list or checklist marker.
        public var content: NSRange
        public var title: String
    }

    /// The list items (or plain lines) a selection covers, as sub-issue titles: markers and
    /// surrounding spaces removed, empty lines, headings' hashes and lines that already mention
    /// an issue skipped. With no selection (a whole comment), its list items when it has a
    /// list, else every line.
    public static func contentItems(_ text: String, selection: NSRange? = nil) -> [ContentItem] {
        let ns = text as NSString
        if selection == nil {
            let listLines = lines(ns).filter { MarkdownEditing.listMarker(ns.substring(with: $0)) != nil && !ns.substring(with: $0).hasPrefix(">") }
            if !listLines.isEmpty {
                let items = listLines.flatMap { contentItems(text, selection: NSRange(location: $0.location, length: max(1, $0.length))) }
                var seen = Set<Int>()
                return items.filter { seen.insert($0.content.location).inserted }
            }
        }
        let span = selection.map { $0.length > 0 ? ns.lineRange(for: $0) : ns.lineRange(for: $0) } ?? NSRange(location: 0, length: ns.length)
        let code = fences(in: text)
        return lines(ns).compactMap { l in
            guard NSIntersectionRange(l, span).length > 0 || (l.length == 0 && l.location == span.location) else { return nil }
            guard !inCode(code, l, ns.length) else { return nil }
            let s = ns.substring(with: l)
            let body = MarkdownEditing.stripPrefix(s)
            let start = l.location + (s as NSString).length - (body as NSString).length
            let lead = body.prefix { $0 == " " }.count
            let trimmed = body.trimmingCharacters(in: .whitespaces)
            guard !trimmed.isEmpty, !trimmed.hasPrefix("```"), !trimmed.contains("tangent://issue/"),
                  !trimmed.hasPrefix("<details"), trimmed != "</details>" else { return nil }
            return ContentItem(content: NSRange(location: start + lead, length: (trimmed as NSString).length), title: plainInline(trimmed))
        }
    }

    /// Replaces each item's text with its new issue's mention, keeping list markers.
    public static func replaceItems(_ text: String, _ items: [ContentItem], with mentions: [String]) -> String {
        var out = text as NSString
        for (item, md) in zip(items, mentions).sorted(by: { $0.0.content.location > $1.0.content.location }) {
            out = out.replacingCharacters(in: item.content, with: md) as NSString
        }
        return out as String
    }
}

/// Whether the bundled Mermaid renderer may start (EDIT-12). It must never reach the network:
/// when WebKit cannot compile the rule that blocks every network address, it fails closed and
/// draws nothing, and the editors show the diagrams' source instead.
public enum MermaidOffline: Equatable, Sendable {
    case render
    case failClosed(String)

    /// WebKit's content rules that block every address outside the page. One rule per scheme: WebKit
    /// refuses a filter with `|` in it, and without a rule list no diagram is drawn at all.
    public static let rules = "[" + ["^https?://", "^wss?://", "^ftp://"].map { #"{"trigger":{"url-filter":"\#($0)"},"action":{"type":"block"}}"# }.joined(separator: ",") + "]"

    public static func start(blockingRuleCompiled: Bool) -> MermaidOffline {
        blockingRuleCompiled ? .render : .failClosed("Diagrams are off: Tangent could not keep the diagram renderer offline, so the source shows instead.")
    }
}
