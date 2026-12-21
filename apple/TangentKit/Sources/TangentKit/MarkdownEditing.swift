import Foundation

/// Editing commands for the Markdown editor, as pure functions over text and a selection
/// (UTF-16 ranges, the unit text views use). Descriptions and comments stay Markdown; the
/// editor styles it as you type and these commands write the syntax for you.
public struct MarkdownEdit: Equatable, Sendable {
    public var text: String
    public var selection: NSRange

    public init(_ text: String, _ selection: NSRange) {
        self.text = text
        self.selection = selection
    }
}

/// Blocks the slash menu inserts.
public enum MarkdownBlock: String, CaseIterable, Sendable {
    case heading1, heading2, heading3, bulleted, numbered, checklist, quote, code, divider
    // Editor blocks (MarkdownBlocks.swift).
    case table, toggle, callout, mermaid, date

    public var title: String {
        switch self {
        case .heading1: "Heading 1"
        case .heading2: "Heading 2"
        case .heading3: "Heading 3"
        case .bulleted: "Bulleted list"
        case .numbered: "Numbered list"
        case .checklist: "Checklist"
        case .quote: "Quote"
        case .code: "Code block"
        case .divider: "Divider"
        case .table: "Table"
        case .toggle: "Collapsible section"
        case .callout: "Callout"
        case .mermaid: "Mermaid diagram"
        case .date: "Date"
        }
    }

    /// What typing it directly looks like, shown beside the menu item.
    public var hint: String {
        switch self {
        case .heading1: "#"
        case .heading2: "##"
        case .heading3: "###"
        case .bulleted: "-"
        case .numbered: "1."
        case .checklist: "[]"
        case .quote: ">"
        case .code: "```"
        case .divider: "---"
        case .table: "|"
        case .toggle: "<details>"
        case .callout: "> [!]"
        case .mermaid: "```mermaid"
        case .date: "@date"
        }
    }

    var prefix: String {
        switch self {
        case .heading1: "# "
        case .heading2: "## "
        case .heading3: "### "
        case .bulleted: "- "
        case .numbered: "1. "
        case .checklist: "- [ ] "
        case .quote: "> "
        case .code, .divider, .table, .toggle, .callout, .mermaid, .date: ""
        }
    }
}

public enum MarkdownEditing {
    // MARK: Lists

    /// Return inside a list item: continue the list on the next line (numbered lists count
    /// up, checked boxes restart unchecked). Return on an empty item ends the list. Nil when
    /// the caret isn't in a list item, so the text view inserts a plain newline.
    public static func newline(_ text: String, caret: Int) -> MarkdownEdit? {
        let ns = text as NSString
        let line = ns.lineRange(for: NSRange(location: caret, length: 0))
        var lineText = ns.substring(with: line)
        if lineText.hasSuffix("\n") { lineText.removeLast() }
        // Code blocks keep indentation and never continue lists; tables move down a row.
        if let e = MarkdownBlocks.codeNewline(text, caret: caret) ?? MarkdownBlocks.tableNewline(text, caret: caret) ?? MarkdownBlocks.toggleNewline(text, caret: caret) { return e }
        guard let marker = listMarker(lineText) else { return nil }
        let lineStart = line.location
        if lineText.count == marker.full.count {
            // Empty item: remove the marker and leave a plain line.
            let removed = ns.replacingCharacters(in: NSRange(location: lineStart, length: (marker.full as NSString).length), with: "")
            return MarkdownEdit(removed, NSRange(location: lineStart, length: 0))
        }
        let next = marker.indent + marker.nextBullet
        let out = ns.replacingCharacters(in: NSRange(location: caret, length: 0), with: "\n" + next)
        return MarkdownEdit(out, NSRange(location: caret + 1 + (next as NSString).length, length: 0))
    }

    struct ListMarker { var indent: String; var full: String; var nextBullet: String }

    static func listMarker(_ line: String) -> ListMarker? {
        let indent = String(line.prefix { $0 == " " || $0 == "\t" })
        let rest = line.dropFirst(indent.count)
        for bullet in ["- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "- ", "* ", "+ "] where rest.hasPrefix(bullet) {
            let next = bullet.contains("[") ? String(bullet.prefix(2)) + "[ ] " : bullet
            return ListMarker(indent: indent, full: indent + bullet, nextBullet: next)
        }
        let digits = rest.prefix { $0.isNumber }
        if !digits.isEmpty, digits.count < 6, rest.dropFirst(digits.count).hasPrefix(". "), let n = Int(digits) {
            return ListMarker(indent: indent, full: indent + digits + ". ", nextBullet: "\(n + 1). ")
        }
        if rest.hasPrefix("> ") { return ListMarker(indent: indent, full: indent + "> ", nextBullet: "> ") }
        return nil
    }

    /// Tab / Shift-Tab on list lines: indent or outdent every selected line by two spaces.
    /// Nil when no selected line is a list item.
    public static func indent(_ text: String, selection: NSRange, outdent: Bool) -> MarkdownEdit? {
        let ns = text as NSString
        let lines = ns.lineRange(for: selection)
        var chunk = ns.substring(with: lines)
        let trailingNewline = chunk.hasSuffix("\n")
        if trailingNewline { chunk.removeLast() }
        var parts = chunk.components(separatedBy: "\n")
        var firstDelta = 0, total = 0, any = false
        for i in parts.indices where listMarker(parts[i]) != nil {
            any = true
            let d: Int
            if outdent {
                let n = parts[i].hasPrefix("  ") ? 2 : (parts[i].first == " " || parts[i].first == "\t" ? 1 : 0)
                parts[i].removeFirst(n)
                d = -n
            } else {
                parts[i] = "  " + parts[i]
                d = 2
            }
            if i == 0 { firstDelta = d }
            total += d
        }
        guard any else { return nil }
        let out = parts.joined(separator: "\n") + (trailingNewline ? "\n" : "")
        let result = ns.replacingCharacters(in: lines, with: out)
        let start = max(lines.location, selection.location + firstDelta)
        return MarkdownEdit(result, NSRange(location: start, length: max(0, selection.length + total - firstDelta)))
    }

    // MARK: Inline styles

    /// Wraps the selection in `marker` (`**` bold, `*` italic, `~~` strike, `` ` `` code), or
    /// unwraps it when it's already wrapped. With no selection, inserts a pair and puts the
    /// caret between them.
    /// The selection without the spaces and newlines at its edges.
    static func hugging(_ ns: NSString, _ selection: NSRange) -> NSRange {
        var r = selection
        let blank = CharacterSet.whitespacesAndNewlines
        func isBlank(_ i: Int) -> Bool { UnicodeScalar(ns.character(at: i)).map(blank.contains) ?? false }
        while r.length > 0, isBlank(r.location) { r.location += 1; r.length -= 1 }
        while r.length > 0, isBlank(r.location + r.length - 1) { r.length -= 1 }
        return r
    }

    public static func toggleWrap(_ text: String, selection: NSRange, marker: String) -> MarkdownEdit {
        toggleWrap(text, selection: selection, open: marker, close: marker)
    }

    /// Underline has no Markdown syntax; it is stored as `<u>…</u>`, which GitHub also renders.
    public static let underline = (open: "<u>", close: "</u>")

    /// `toggleWrap` with different opening and closing markers (`<u>` … `</u>`).
    public static func toggleWrap(_ text: String, selection: NSRange, open: String, close: String) -> MarkdownEdit {
        let ns = text as NSString
        let (m, c) = ((open as NSString).length, (close as NSString).length)
        // Markers hug the words: spaces at either edge of the selection stay outside them.
        let selection = hugging(ns, selection)
        let sel = ns.substring(with: selection)
        // Already wrapped outside the selection: unwrap.
        if selection.location >= m, selection.location + selection.length + c <= ns.length,
           ns.substring(with: NSRange(location: selection.location - m, length: m)) == open,
           ns.substring(with: NSRange(location: selection.location + selection.length, length: c)) == close {
            let outer = NSRange(location: selection.location - m, length: selection.length + m + c)
            return MarkdownEdit(ns.replacingCharacters(in: outer, with: sel), NSRange(location: outer.location, length: selection.length))
        }
        // Wrapped inside the selection: unwrap.
        if sel.count >= open.count + close.count, sel.hasPrefix(open), sel.hasSuffix(close) {
            let inner = String(sel.dropFirst(open.count).dropLast(close.count))
            return MarkdownEdit(ns.replacingCharacters(in: selection, with: inner), NSRange(location: selection.location, length: (inner as NSString).length))
        }
        let wrapped = open + sel + close
        return MarkdownEdit(ns.replacingCharacters(in: selection, with: wrapped), NSRange(location: selection.location + m, length: selection.length))
    }

    /// Makes a link. With a URL (pasted over a selection), the selection becomes its text.
    /// Without one, writes `[text](url)` and selects `url` to type over.
    public static func link(_ text: String, selection: NSRange, url: String? = nil) -> MarkdownEdit {
        let ns = text as NSString
        let selection = hugging(ns, selection)
        let label = ns.substring(with: selection)
        if let url {
            let md = "[\(label.isEmpty ? url : label)](\(url))"
            return MarkdownEdit(ns.replacingCharacters(in: selection, with: md), NSRange(location: selection.location + (md as NSString).length, length: 0))
        }
        let md = "[\(label)](url)"
        let urlStart = selection.location + (label as NSString).length + 3
        if label.isEmpty {
            return MarkdownEdit(ns.replacingCharacters(in: selection, with: md), NSRange(location: selection.location + 1, length: 0))
        }
        return MarkdownEdit(ns.replacingCharacters(in: selection, with: md), NSRange(location: urlStart, length: 3))
    }

    /// True for text that should become a link when pasted over a selection.
    public static func isURL(_ s: String) -> Bool {
        let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.contains(" "), !t.contains("\n"), let u = URL(string: t), let scheme = u.scheme?.lowercased() else { return false }
        return ["http", "https", "mailto", "tangent"].contains(scheme) && (u.host != nil || scheme == "mailto")
    }

    // MARK: Slash menu

    /// The `/query` being typed at the caret, when it starts a line or follows a space.
    public static func slashQuery(_ text: String, caret: Int) -> (range: NSRange, query: String)? {
        let ns = text as NSString
        guard caret <= ns.length else { return nil }
        var i = caret - 1
        while i >= 0 {
            let c = ns.character(at: i)
            if c == 0x2F /* / */ {
                let before: unichar? = i > 0 ? ns.character(at: i - 1) : nil
                guard before == nil || before == 0x20 || before == 0x0A else { return nil }
                let q = ns.substring(with: NSRange(location: i + 1, length: caret - i - 1))
                return (NSRange(location: i, length: caret - i), q)
            }
            if c == 0x20 || c == 0x0A || caret - i > 24 { return nil }
            i -= 1
        }
        return nil
    }

    // MARK: Mentions

    /// The `@query` being typed at the caret, when the `@` starts a line or follows a space
    /// or an opening bracket. The query may hold one space ("@Maya C").
    public static func mentionQuery(_ text: String, caret: Int) -> (range: NSRange, query: String)? {
        let ns = text as NSString
        guard caret <= ns.length else { return nil }
        var i = caret - 1, spaces = 0
        while i >= 0, caret - i <= 32 {
            let c = ns.character(at: i)
            if c == 0x40 /* @ */ {
                let before: unichar? = i > 0 ? ns.character(at: i - 1) : nil
                guard before == nil || before == 0x20 || before == 0x0A || before == 0x28 else { return nil }
                let q = ns.substring(with: NSRange(location: i + 1, length: caret - i - 1))
                if q.hasPrefix(" ") || q.hasSuffix("  ") { return nil }
                return (NSRange(location: i, length: caret - i), q)
            }
            if c == 0x0A { return nil }
            if c == 0x20 { spaces += 1; if spaces > 1 { return nil } }
            i -= 1
        }
        return nil
    }

    /// People whose name matches the typed query: name start first, then a word start,
    /// then a fuzzy match. An empty query lists everyone.
    public static func people(_ users: [User], matching query: String, limit: Int = 8) -> [User] {
        let q = query.lowercased()
        let ranked: [(Int, User)] = users.compactMap { u in
            let n = u.name.lowercased()
            if q.isEmpty || n.hasPrefix(q) { return (0, u) }
            if n.contains(" " + q) || (u.email?.lowercased().hasPrefix(q) ?? false) { return (1, u) }
            if Fuzzy.matches(q, n) { return (2, u) }
            return nil
        }
        return ranked.sorted { ($0.0, $0.1.name) < ($1.0, $1.1.name) }.prefix(limit).map(\.1)
    }

    /// Replaces the typed `@query` with a mention link and a trailing space.
    public static func mention(_ text: String, range: NSRange, userId: String, name: String) -> MarkdownEdit {
        let insert = "[@\(name)](tangent://user/\(userId)) "
        let out = (text as NSString).replacingCharacters(in: range, with: insert)
        return MarkdownEdit(out, NSRange(location: range.location + (insert as NSString).length, length: 0))
    }

    public static func blocks(matching query: String) -> [MarkdownBlock] {
        let q = query.lowercased()
        guard !q.isEmpty else { return MarkdownBlock.allCases }
        // Title starts first, then word starts, then letters in order.
        return MarkdownBlock.allCases.compactMap { b -> (Int, MarkdownBlock)? in
            let t = b.title.lowercased()
            if t.hasPrefix(q) || (b == .checklist && "todo".hasPrefix(q)) { return (0, b) }
            if t.contains(" " + q) { return (1, b) }
            return Fuzzy.matches(q, t) ? (2, b) : nil
        }.enumerated().sorted { ($0.element.0, $0.offset) < ($1.element.0, $1.offset) }.map(\.element.1)
    }

    /// Replaces the typed `/query` with a block: line prefixes for headings, lists and
    /// quotes (replacing any prefix the line had), a fenced block for code, a rule for dividers.
    public static func apply(_ block: MarkdownBlock, _ text: String, slash: NSRange) -> MarkdownEdit {
        let ns = (text as NSString).replacingCharacters(in: slash, with: "") as NSString
        let caret = slash.location
        let line = ns.lineRange(for: NSRange(location: caret, length: 0))
        var lineText = ns.substring(with: line)
        let hadNewline = lineText.hasSuffix("\n")
        if hadNewline { lineText.removeLast() }
        switch block {
        case .code:
            let insert = "```\n\n```"
            let out = ns.replacingCharacters(in: NSRange(location: caret, length: 0), with: insert)
            return MarkdownEdit(out, NSRange(location: caret + 4, length: 0))
        case .divider:
            let insert = (caret == line.location ? "" : "\n") + "---\n"
            let out = ns.replacingCharacters(in: NSRange(location: caret, length: 0), with: insert)
            return MarkdownEdit(out, NSRange(location: caret + (insert as NSString).length, length: 0))
        case .table, .toggle, .callout, .mermaid, .date:
            return MarkdownBlocks.apply(block, ns as String, caret: caret)
        default:
            let body = stripPrefix(lineText)
            let newLine = block.prefix + body
            let out = ns.replacingCharacters(in: NSRange(location: line.location, length: (lineText as NSString).length), with: newLine)
            let caretInBody = caret - line.location - ((lineText as NSString).length - (body as NSString).length)
            return MarkdownEdit(out, NSRange(location: line.location + (block.prefix as NSString).length + max(0, caretInBody), length: 0))
        }
    }

    /// A format-bar button for a line block: turns the caret's line into `block`, or back to
    /// plain text when it already is one. Code and dividers insert as from the slash menu.
    public static func toggleLine(_ block: MarkdownBlock, _ text: String, selection: NSRange) -> MarkdownEdit {
        let ns = text as NSString
        let caret = selection.location
        let line = ns.lineRange(for: NSRange(location: caret, length: 0))
        var lineText = ns.substring(with: line)
        if lineText.hasSuffix("\n") { lineText.removeLast() }
        let body = stripPrefix(lineText)
        let prefixLength = (lineText as NSString).length - (body as NSString).length
        let prefix = (lineText as NSString).substring(to: prefixLength)
        guard block != .code, block != .divider, lineBlock(prefix) == block else {
            return apply(block, text, slash: NSRange(location: caret, length: 0))
        }
        let out = ns.replacingCharacters(in: NSRange(location: line.location, length: prefixLength), with: "")
        return MarkdownEdit(out, NSRange(location: max(line.location, caret - prefixLength), length: 0))
    }

    /// Which block a line prefix (as `stripPrefix` removes it) stands for.
    static func lineBlock(_ prefix: String) -> MarkdownBlock? {
        let p = prefix.drop { $0 == " " || $0 == "\t" }
        if p.hasPrefix("### ") { return .heading3 }
        if p.hasPrefix("## ") { return .heading2 }
        if p.hasPrefix("# ") { return .heading1 }
        if p.contains("[") { return .checklist }
        if p.hasPrefix("- ") || p.hasPrefix("* ") || p.hasPrefix("+ ") { return .bulleted }
        if p.first?.isNumber == true { return .numbered }
        if p.hasPrefix("> ") { return .quote }
        return nil
    }

    /// The line without a heading, list, checklist or quote prefix.
    static func stripPrefix(_ line: String) -> String {
        var s = Substring(line)
        while s.hasPrefix(" ") { s = s.dropFirst() }
        if s.hasPrefix("#") {
            let hashes = s.prefix { $0 == "#" }
            if hashes.count <= 6, s.dropFirst(hashes.count).hasPrefix(" ") { return String(s.dropFirst(hashes.count + 1)) }
        }
        if let m = listMarker(String(s)) { return String(s.dropFirst(m.full.count)) }
        return String(s)
    }

    /// Toggles the checkbox on a checklist line containing `location` (a click on `[ ]`).
    public static func toggleCheckbox(_ text: String, at location: Int) -> String? {
        let ns = text as NSString
        let line = ns.lineRange(for: NSRange(location: location, length: 0))
        let s = ns.substring(with: line)
        for (from, to) in [("- [ ] ", "- [x] "), ("- [x] ", "- [ ] "), ("- [X] ", "- [ ] ")] {
            if let r = s.range(of: from), s[s.startIndex..<r.lowerBound].allSatisfy({ $0 == " " }) {
                return ns.replacingCharacters(in: line, with: s.replacingCharacters(in: r, with: to))
            }
        }
        return nil
    }
}

// MARK: - Named editors

/// Names of the editors on screen that buttons and automation reach by name.
public enum EditorNames {
    /// A thread's reply box. Every open thread card has its own, so the paperclip, a drop and
    /// ⌘⇧A attach to the thread they belong to.
    public static func reply(_ rootCommentId: String) -> String { "reply-\(rootCommentId)" }
}

/// Editors on screen by name, held weakly: what a paperclip or emoji button next to an editor
/// (and automation) acts on. A box that goes away removes only itself, never a newer box
/// registered under the same name.
@MainActor
public final class EditorRegistry<Editor: AnyObject> {
    private struct Weak { weak var value: Editor? }
    private var named: [String: Weak] = [:]

    public init() {}

    public func register(_ editor: Editor, as name: String) { named[name] = Weak(value: editor) }

    public func unregister(_ editor: Editor, as name: String) {
        if let current = named[name]?.value, current !== editor { return }
        named[name] = nil
    }

    public func editor(_ name: String) -> Editor? { named[name]?.value }
}
