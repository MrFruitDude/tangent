import Foundation

// GitHub's Markdown as blocks, for reading pull requests: descriptions, comments, reviews and
// guides. The editor has its own rules (`MarkdownBlocks`); this reads what people and tools write
// on GitHub, including the HTML it allows (details, tables of screenshots, centred images).
// Text inside a block stays Markdown; `GitHubInline` prepares it for `AttributedString`.

public indirect enum GitHubBlock: Equatable, Sendable {
    case heading(Int, String)
    case paragraph(String)
    case list(ordered: Bool, start: Int, items: [GitHubListItem])
    case quote([GitHubBlock])
    /// `> [!NOTE]`: note, tip, important, warning or caution.
    case alert(String, [GitHubBlock])
    case code(language: String, text: String)
    case table(GitHubTable)
    case details(summary: String, open: Bool, [GitHubBlock])
    /// Images and videos that stand together on their own.
    case media([GitHubMedia])
    case rule
}

public struct GitHubListItem: Equatable, Sendable {
    /// A task's box; nil for a plain item.
    public var checked: Bool?
    public var blocks: [GitHubBlock]
}

public struct GitHubCell: Equatable, Sendable {
    public var text: String
    public var media: [GitHubMedia]
}

public struct GitHubTable: Equatable, Sendable {
    public enum Align: Sendable { case leading, center, trailing }
    public var head: [GitHubCell]
    public var align: [Align]
    public var rows: [[GitHubCell]]
    /// A table that lays out screenshots side by side, not data.
    public var showsMedia: Bool { (head + rows.flatMap { $0 }).contains { !$0.media.isEmpty } }
}

public struct GitHubMedia: Equatable, Sendable {
    /// GitHub's upload addresses don't say whether they are an image or a video.
    public enum Kind: Sendable { case image, video, upload }
    public var kind: Kind
    public var url: String
    public var label: String
    /// The width the author asked for, in points.
    public var width: Double?
    /// Where a click leads, for an image inside a link.
    public var link: String?

    public init(kind: Kind, url: String, label: String = "", width: Double? = nil, link: String? = nil) {
        self.kind = kind; self.url = url; self.label = label; self.width = width; self.link = link
    }

    static func kind(of url: String) -> Kind {
        let ext = (URL(string: url)?.pathExtension ?? "").lowercased()
        if ["mp4", "mov", "m4v", "webm"].contains(ext) { return .video }
        return isUpload(url) && ext.isEmpty ? .upload : .image
    }

    /// A file dropped into a comment: `github.com/user-attachments/assets/…`, or the older form
    /// under the repository.
    public static func isUpload(_ url: String) -> Bool {
        url.wholeMatch(of: /https:\/\/github\.com\/(?:user-attachments\/assets|[\w.-]+\/[\w.-]+\/assets\/\d+)\/[\w.-]+/) != nil
    }

    /// The address to load it from: GitHub's own files through the Tangent server, which reads
    /// them with my GitHub sign-in (a private repository's need it); anything else as it is.
    public func source(for ref: PRRef) -> String {
        guard let u = URL(string: url), let host = u.host?.lowercased(),
              Self.isUpload(url) || host == "private-user-images.githubusercontent.com" || host == "raw.githubusercontent.com"
                || (host == "github.com" && u.pathComponents.count > 5 && u.pathComponents[3] == "raw") else { return url }
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        guard let q = url.addingPercentEncoding(withAllowedCharacters: allowed) else { return url }
        return ref.path + "/media?url=" + q + (ref.host.map { "&host=\($0)" } ?? "")
    }
}

public enum GitHubMarkdown {
    public static func parse(_ text: String) -> [GitHubBlock] {
        let plain = text.replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\r", with: "\n")
        return blocks(withoutComments(plain).components(separatedBy: "\n"), depth: 0)
    }

    // MARK: Blocks

    /// Quotes, lists and details nest at most this deep; what is deeper reads as text.
    private static let maxDepth = 12

    private static func blocks(_ lines: [String], depth: Int) -> [GitHubBlock] {
        var out: [GitHubBlock] = []
        var para: [String] = []
        var i = 0
        func flush() {
            guard !para.isEmpty else { return }
            out += paragraph(para.joined(separator: "\n"))
            para = []
        }
        while i < lines.count {
            let line = lines[i]
            let t = line.trimmingCharacters(in: .whitespaces)
            if t.isEmpty { flush(); i += 1; continue }
            if let f = Fence(line) {
                flush()
                var body: [String] = []
                i += 1
                while i < lines.count, !f.closes(lines[i]) { body.append(f.dedent(lines[i])); i += 1 }
                i += 1
                out.append(.code(language: f.language, text: body.joined(separator: "\n")))
                continue
            }
            if depth < maxDepth, let d = details(lines, at: i, depth: depth) {
                flush(); out.append(d.block); i = d.next
                continue
            }
            if let table = htmlTable(lines, at: i) {
                flush(); out.append(.table(table.table)); i = table.next
                continue
            }
            if let h = heading(t) { flush(); out.append(h); i += 1; continue }
            if !para.isEmpty, t.allSatisfy({ $0 == "=" }) || (t.count > 1 && t.allSatisfy { $0 == "-" }) {
                out.append(.heading(t.hasPrefix("=") ? 1 : 2, GitHubInline.html(para.joined(separator: " "))))
                para = []; i += 1
                continue
            }
            if isRule(t) { flush(); out.append(.rule); i += 1; continue }
            if t.hasPrefix(">"), depth < maxDepth {
                flush()
                var inner: [String] = []
                while i < lines.count {
                    let s = lines[i].trimmingCharacters(in: .whitespaces)
                    if s.hasPrefix(">") {
                        let rest = s.dropFirst()
                        inner.append(String(rest.hasPrefix(" ") ? rest.dropFirst() : rest))
                    } else if !s.isEmpty, let last = inner.last?.trimmingCharacters(in: .whitespaces), !last.isEmpty, !startsBlock(lines[i]), Fence(last) == nil {
                        inner.append(s)  // a quoted paragraph going on without its mark
                    } else { break }
                    i += 1
                }
                if let m = inner.first?.trimmingCharacters(in: .whitespaces).wholeMatch(of: /\[!(\w+)\]/), ["note", "tip", "important", "warning", "caution"].contains(m.1.lowercased()) {
                    out.append(.alert(m.1.lowercased(), blocks(Array(inner.dropFirst()), depth: depth + 1)))
                } else {
                    out.append(.quote(blocks(inner, depth: depth + 1)))
                }
                continue
            }
            // Only a list that starts at 1 may follow a paragraph without a blank line, so a
            // sentence that happens to break before "2026. " stays one.
            if depth < maxDepth, let m = Marker(line), para.isEmpty || !m.ordered || m.number == 1 {
                flush()
                let l = list(lines, at: i, first: m, depth: depth)
                out.append(l.block); i = l.next
                continue
            }
            if line.contains("|"), i + 1 < lines.count, let align = delimiters(lines[i + 1]) {
                let head = cells(line)
                if head.count == align.count {
                    flush()
                    var rows: [[GitHubCell]] = []
                    i += 2
                    while i < lines.count, !lines[i].trimmingCharacters(in: .whitespaces).isEmpty, lines[i].contains("|") || !startsBlock(lines[i]) {
                        let c = cells(lines[i])
                        rows.append((0..<align.count).map { $0 < c.count ? c[$0] : GitHubCell(text: "", media: []) })
                        i += 1
                    }
                    out.append(.table(GitHubTable(head: head, align: align, rows: rows)))
                    continue
                }
            }
            if para.isEmpty, line.hasPrefix("    ") || line.hasPrefix("\t") {
                var body: [String] = []
                while i < lines.count, lines[i].hasPrefix("    ") || lines[i].hasPrefix("\t") || lines[i].trimmingCharacters(in: .whitespaces).isEmpty {
                    body.append(lines[i].hasPrefix("\t") ? String(lines[i].dropFirst()) : String(lines[i].dropFirst(4)))
                    i += 1
                }
                while body.last?.isEmpty == true { body.removeLast() }
                out.append(.code(language: "", text: body.joined(separator: "\n")))
                continue
            }
            para.append(t)
            i += 1
        }
        flush()
        return out
    }

    private static func startsBlock(_ line: String) -> Bool {
        let t = line.trimmingCharacters(in: .whitespaces)
        return t.hasPrefix(">") || Fence(line) != nil || heading(t) != nil || isRule(t) || Marker(line) != nil || t.lowercased().hasPrefix("<details") || t.lowercased().hasPrefix("<table")
    }

    private struct Fence {
        let mark: Character, count: Int, indent: Int, language: String

        init?(_ line: String) {
            let indent = line.prefix { $0 == " " }.count
            let rest = line.dropFirst(indent)
            guard indent < 4, let mark = rest.first, mark == "`" || mark == "~" else { return nil }
            let count = rest.prefix { $0 == mark }.count
            let info = rest.dropFirst(count).trimmingCharacters(in: .whitespaces)
            guard count >= 3, mark == "~" || !info.contains("`") else { return nil }
            (self.mark, self.count, self.indent) = (mark, count, indent)
            language = info.split(separator: " ").first.map { $0.lowercased() } ?? ""
        }

        func closes(_ line: String) -> Bool {
            let t = line.trimmingCharacters(in: .whitespaces)
            return t.count >= count && t.allSatisfy { $0 == mark }
        }

        func dedent(_ line: String) -> String { String(line.dropFirst(min(indent, line.prefix { $0 == " " }.count))) }
    }

    private static func heading(_ t: String) -> GitHubBlock? {
        if let m = t.wholeMatch(of: /(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?/) { return .heading(m.1.count, GitHubInline.html(String(m.2 ?? ""))) }
        if let m = t.wholeMatch(of: /<h([1-6])[^>]*>(.*?)<\/h[1-6]>/.ignoresCase()) { return .heading(Int(m.1) ?? 2, GitHubInline.html(String(m.2))) }
        return nil
    }

    private static func isRule(_ t: String) -> Bool {
        let s = t.filter { $0 != " " }
        guard s.count >= 3, let c = s.first, "-*_".contains(c) else { return t.wholeMatch(of: /<hr\s*\/?>/.ignoresCase()) != nil }
        return s.allSatisfy { $0 == c }
    }

    // MARK: Lists

    private struct Marker {
        let indent: Int, ordered: Bool, number: Int, sign: Character
        /// Where the item's text starts: what the lines that belong to it are indented by.
        let content: Int
        let text: String

        init?(_ line: String) {
            let s = line.replacingOccurrences(of: "\t", with: "    ")
            guard let m = s.wholeMatch(of: /( *)([-*+]|(\d{1,9})([.)]))( +(.*)|)/), !isRule(s.trimmingCharacters(in: .whitespaces)) else { return nil }
            indent = m.1.count
            ordered = m.3 != nil
            number = m.3.flatMap { Int($0) } ?? 1
            sign = m.4?.first ?? m.2.first ?? "-"
            text = String(m.6 ?? "")
            let spaces = m.5.count - (m.6?.count ?? 0)
            // Text far to the right of its mark is indented code inside the item.
            content = indent + m.2.count + (spaces > 4 || spaces == 0 ? 1 : spaces)
        }
    }

    private static func list(_ lines: [String], at start: Int, first: Marker, depth: Int) -> (block: GitHubBlock, next: Int) {
        var items: [GitHubListItem] = []
        var i = start
        while i < lines.count, let m = Marker(lines[i]), m.indent < first.content, items.isEmpty || (m.ordered == first.ordered && m.sign == first.sign) {
            var body = [m.text]
            i += 1
            var blank = false
            while i < lines.count {
                let line = lines[i].replacingOccurrences(of: "\t", with: "    ")
                if line.trimmingCharacters(in: .whitespaces).isEmpty { blank = true; body.append(""); i += 1; continue }
                let indent = line.prefix { $0 == " " }.count
                // Two spaces are enough under a number too: many tools write it that way.
                if indent >= m.content || (indent >= m.indent + 2 && (Marker(line) != nil || Fence(line) != nil || blank)) {
                    body.append(String(line.dropFirst(min(indent, m.content))))
                } else if !blank, Marker(line) == nil, !startsBlock(line) {
                    body.append(line.trimmingCharacters(in: .whitespaces))
                } else { break }
                blank = false
                i += 1
            }
            var checked: Bool?
            if let task = body[0].prefixMatch(of: /\[([ xX])\][ \t]+/) {
                checked = task.1 != " "
                body[0].removeSubrange(task.range)
            }
            items.append(GitHubListItem(checked: checked, blocks: blocks(body, depth: depth + 1)))
        }
        return (.list(ordered: first.ordered, start: first.number, items: items), i)
    }

    // MARK: Tables

    private static func delimiters(_ line: String) -> [GitHubTable.Align]? {
        guard line.contains("-"), line.contains("|") || line.contains(":") || line.trimmingCharacters(in: .whitespaces).allSatisfy({ $0 == "-" }) else { return nil }
        var out: [GitHubTable.Align] = []
        for c in split(line) {
            guard c.wholeMatch(of: /:?-+:?/) != nil else { return nil }
            out.append(c.hasSuffix(":") ? (c.hasPrefix(":") ? .center : .trailing) : .leading)
        }
        return out.isEmpty ? nil : out
    }

    /// A row's cells: `|` splits, `\|` is a bar in the text.
    private static func split(_ line: String) -> [String] {
        var t = Substring(line.trimmingCharacters(in: .whitespaces))
        if t.hasPrefix("|") { t = t.dropFirst() }
        if t.hasSuffix("|"), !t.hasSuffix("\\|") { t = t.dropLast() }
        var out = [""]
        var escaped = false
        for c in t {
            if escaped {
                out[out.count - 1] += c == "|" ? "|" : "\\\(c)"
                escaped = false
            } else if c == "\\" { escaped = true } else if c == "|" { out.append("") } else { out[out.count - 1].append(c) }
        }
        if escaped { out[out.count - 1] += "\\" }
        return out.map { $0.trimmingCharacters(in: .whitespaces) }
    }

    private static func cells(_ line: String) -> [GitHubCell] { split(line).map(cell) }

    private static func cell(_ raw: String) -> GitHubCell {
        let m = GitHubInline.media(GitHubInline.html(raw))
        return GitHubCell(text: m.text, media: m.media)
    }

    private static func htmlTable(_ lines: [String], at start: Int) -> (table: GitHubTable, next: Int)? {
        guard lines[start].trimmingCharacters(in: .whitespaces).lowercased().hasPrefix("<table"),
              let end = (start..<lines.count).first(where: { lines[$0].lowercased().contains("</table>") }) else { return nil }
        let html = lines[start...end].joined(separator: "\n")
        var head: [GitHubCell] = []
        var rows: [[GitHubCell]] = []
        for r in html.matches(of: /<tr[^>]*>(.*?)<\/tr>/.dotMatchesNewlines().ignoresCase()) {
            let found = r.1.matches(of: /<(t[hd])[^>]*>(.*?)<\/t[hd]>/.dotMatchesNewlines().ignoresCase())
            let row = found.map { cell($0.2.trimmingCharacters(in: .whitespacesAndNewlines)) }
            if row.isEmpty { continue }
            if head.isEmpty, rows.isEmpty, found.allSatisfy({ $0.1.lowercased() == "th" }) { head = row } else { rows.append(row) }
        }
        let columns = max(head.count, rows.map(\.count).max() ?? 0)
        guard columns > 0 else { return nil }
        let pad = { (r: [GitHubCell]) in r + Array(repeating: GitHubCell(text: "", media: []), count: columns - r.count) }
        return (GitHubTable(head: head.isEmpty ? [] : pad(head), align: Array(repeating: .leading, count: columns), rows: rows.map(pad)), end + 1)
    }

    // MARK: Details

    private static func details(_ lines: [String], at start: Int, depth: Int) -> (block: GitHubBlock, next: Int)? {
        guard let head = lines[start].trimmingCharacters(in: .whitespaces).prefixMatch(of: /<details(\s[^>]*)?>/.ignoresCase()) else { return nil }
        var level = 0
        var end: Int?
        var fence: Fence?
        for i in start..<lines.count {
            // A closing tag shown in a code block isn't this section's.
            if let f = fence { if f.closes(lines[i]) { fence = nil }; continue }
            if let f = Fence(lines[i]) { fence = f; continue }
            level += lines[i].matches(of: /<details[\s>]/.ignoresCase()).count
            level -= lines[i].matches(of: /<\/details>/.ignoresCase()).count
            if level <= 0 { end = i; break }
        }
        let last = end ?? lines.count - 1
        var inner = lines[start...last].joined(separator: "\n").trimmingCharacters(in: .whitespaces)
        inner.removeSubrange(inner.startIndex..<inner.index(inner.startIndex, offsetBy: head.0.count))
        if end != nil, let close = inner.range(of: "</details>", options: [.caseInsensitive, .backwards]) { inner.removeSubrange(close.lowerBound...) }
        var summary = "Details"
        if let s = inner.firstMatch(of: /<summary[^>]*>(.*?)<\/summary>/.dotMatchesNewlines().ignoresCase()) {
            summary = GitHubInline.html(s.1.trimmingCharacters(in: .whitespacesAndNewlines).replacing(/<\/?h[1-6][^>]*>/.ignoresCase(), with: ""))
            inner.removeSubrange(s.range)
        }
        let open = head.1?.lowercased().contains("open") ?? false
        return (.details(summary: summary, open: open, blocks(inner.components(separatedBy: "\n"), depth: depth + 1)), last + 1)
    }

    // MARK: Paragraphs

    private static func paragraph(_ raw: String) -> [GitHubBlock] {
        let m = GitHubInline.media(GitHubInline.html(raw))
        var out: [GitHubBlock] = []
        if !m.text.isEmpty { out.append(.paragraph(m.text)) }
        if !m.media.isEmpty { out.append(.media(m.media)) }
        return out
    }

    /// Without HTML comments, which templates and tools leave behind; those in code stay.
    static func withoutComments(_ text: String) -> String {
        guard text.contains("<!--") else { return text }
        var out: [String] = []
        var fence: Fence?
        var hidden = false
        for line in text.components(separatedBy: "\n") {
            if let f = fence { out.append(line); if f.closes(line) { fence = nil }; continue }
            if !hidden, let f = Fence(line) { fence = f; out.append(line); continue }
            var rest = Substring(line), shown = ""
            let wasHidden = hidden
            while !rest.isEmpty {
                if hidden {
                    guard let r = rest.range(of: "-->") else { rest = ""; break }
                    rest = rest[r.upperBound...]; hidden = false
                } else if let r = rest.range(of: "<!--"), rest[..<r.lowerBound].filter({ $0 == "`" }).count % 2 == 0 {
                    shown += rest[..<r.lowerBound]; rest = rest[r.upperBound...]; hidden = true
                } else { shown += rest; rest = "" }
            }
            // A line that was only a comment leaves nothing, not a paragraph break.
            if shown.trimmingCharacters(in: .whitespaces).isEmpty, wasHidden || shown != line { continue }
            out.append(shown)
        }
        return out.joined(separator: "\n")
    }
}

/// Text inside a block: GitHub's HTML as Markdown, images taken out, and links for what GitHub
/// links by itself.
public enum GitHubInline {
    /// `transform` on the parts of `text` outside code spans.
    private static func outsideCode(_ text: String, _ transform: (String) -> String) -> String {
        var out = "", last = text.startIndex
        for m in text.matches(of: /(`+)(?:.|\n)*?[^`]\1(?!`)/) {
            out += transform(String(text[last..<m.range.lowerBound])) + text[m.range]
            last = m.range.upperBound
        }
        return out + transform(String(text[last...]))
    }

    /// The HTML GitHub shows, as the Markdown that means the same; other tags are dropped.
    static func html(_ text: String) -> String {
        guard text.contains("<") else { return text.trimmingCharacters(in: .whitespacesAndNewlines) }
        return outsideCode(text) { part in
            guard part.contains("<") else { return part }
            var s = part
            s = s.replacing(/<br\s*\/?>\n?/.ignoresCase(), with: "\n")
            s = s.replacing(/<(img|video|source)\b([^>]*?)\/?>/.ignoresCase()) { m in
                let tag = m.1.lowercased(), attributes = String(m.2)
                func value(_ name: String) -> String? {
                    guard let r = try? Regex("(?:^|\\s)\(name)\\s*=\\s*(?:\"([^\"]*)\"|'([^']*)'|([^\\s\"'>]+))").ignoresCase(), let f = attributes.firstMatch(of: r) else { return nil }
                    return (1...3).lazy.compactMap { f.output[$0].substring.map(String.init) }.first
                }
                // A <picture>'s sources are the same image for other screens.
                guard let src = value("src"), tag != "source" || GitHubMedia.kind(of: src) == .video else { return "" }
                let width = value("width").flatMap { Double($0.replacingOccurrences(of: "px", with: "")) }.map { "{width=\($0)}" } ?? ""
                return "![\(tag == "img" ? (value("alt") ?? "").replacing(/[\[\]\n]/, with: " ") : "video")](\(src))\(width)"
            }
            s = s.replacing(/<a\b[^>]*?href\s*=\s*["']([^"']*)["'][^>]*>(.*?)<\/a>/.ignoresCase().dotMatchesNewlines()) { "[\($0.2)](\($0.1))" }
            s = s.replacing(/<\/?(?:b|strong)>/.ignoresCase(), with: "**")
            s = s.replacing(/<\/?(?:i|em)>/.ignoresCase(), with: "*")
            s = s.replacing(/<\/?(?:s|del|strike)>/.ignoresCase(), with: "~~")
            s = s.replacing(/<\/?(?:code|kbd|samp|tt)>/.ignoresCase(), with: "`")
            s = s.replacing(/<li>\s*/.ignoresCase(), with: "\n• ")
            s = s.replacing(/<\/?(?:p|div|span|center|picture|video|source|sub|sup|ins|u|small|big|font|ul|ol|li|dl|dt|dd|tbody|thead|table|tr|td|th|summary|details|h[1-6]|a|blockquote|pre|g-emoji)(?:\s[^>]*)?\/?>/.ignoresCase(), with: "")
            return s
        }.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The text without its images and videos, and those.
    static func media(_ text: String) -> (text: String, media: [GitHubMedia]) {
        guard text.contains("](") || text.contains("https://github.com/") else { return (text, []) }
        var found: [GitHubMedia] = []
        let rest = outsideCode(text) { part in
            var s = part
            func image(_ alt: Substring, _ url: Substring, _ width: Substring?, _ link: Substring?) {
                let u = String(url)
                found.append(GitHubMedia(kind: alt == "video" && GitHubMedia.kind(of: u) != .image ? .video : GitHubMedia.kind(of: u), url: u, label: alt == "video" ? "" : String(alt), width: width.flatMap { Double($0) }, link: link.map(String.init)))
            }
            s = s.replacing(/(?:\[\s*!\[([^\]]*)\]\(\s*<?([^\s)>]+)>?(?:\s+["'][^)]*["'])?\s*\)(?:\{width=([\d.]+)\})?\s*\]\(\s*([^\s)]+)[^)]*\))|(?:!\[([^\]]*)\]\(\s*<?([^\s)>]+)>?(?:\s+["'][^)]*["'])?\s*\)(?:\{width=([\d.]+)\})?)/) { m in
                if let u = m.2 { image(m.1 ?? "", u, m.3, m.4) } else if let u = m.6 { image(m.5 ?? "", u, m.7, nil) }
                return ""
            }
            // An upload's bare address on its own line is how GitHub writes a dropped video.
            return s.components(separatedBy: "\n").filter { line in
                let t = line.trimmingCharacters(in: .whitespaces)
                guard GitHubMedia.isUpload(t) else { return true }
                found.append(GitHubMedia(kind: GitHubMedia.kind(of: t), url: t))
                return false
            }.joined(separator: "\n")
        }
        guard !found.isEmpty else { return (text, []) }
        return (rest.replacing(/\n{2,}/, with: "\n").trimmingCharacters(in: .whitespacesAndNewlines), found)
    }

    /// `text` with links for addresses, `#12`, `owner/repo#12`, `@people` and commits, and
    /// common emoji names as emoji. Existing links and code stay as they are.
    public static func linked(_ text: String, ref: PRRef?) -> String {
        let host = "https://" + (ref?.host ?? "github.com")
        return outsideCode(text) { part in
            var out = "", last = part.startIndex
            // Links and escapes written in the text first, so nothing inside them is linked again.
            for m in part.matches(of: /\[(?:[^\[\]]|\[[^\]]*\])*\]\([^)\s]*(?:\s+"[^"]*")?\)|<https?:\/\/[^>\s]+>|\\./) {
                out += link(String(part[last..<m.range.lowerBound]), host: host, repo: ref?.repo) + part[m.range]
                last = m.range.upperBound
            }
            return out + link(String(part[last...]), host: host, repo: ref?.repo)
        }
    }

    /// The words alone, on one line: for a preview.
    public static func plain(_ text: String) -> String {
        let shown = media(html(GitHubMarkdown.withoutComments(text))).text.components(separatedBy: "\n").map { $0.replacing(/^\s*(?:#{1,6}|>|[-*+]|\d+\.)\s+/, with: "") }.joined(separator: " ")
        let a = try? AttributedString(markdown: shown, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))
        return (a.map { String($0.characters) } ?? shown).split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }

    private static let emoji: [String: String] = [
        "warning": "⚠️", "white_check_mark": "✅", "heavy_check_mark": "✔️", "x": "❌", "rocket": "🚀", "tada": "🎉", "bug": "🐛", "sparkles": "✨", "memo": "📝",
        "fire": "🔥", "lock": "🔒", "zap": "⚡️", "bulb": "💡", "mag": "🔍", "eyes": "👀", "+1": "👍", "-1": "👎", "heart": "❤️", "wrench": "🔧", "hammer": "🔨",
        "package": "📦", "recycle": "♻️", "construction": "🚧", "rotating_light": "🚨", "information_source": "ℹ️", "question": "❓", "exclamation": "❗️", "robot": "🤖",
        "red_circle": "🔴", "green_circle": "🟢", "yellow_circle": "🟡", "large_blue_circle": "🔵", "blue_circle": "🔵", "orange_circle": "🟠", "white_circle": "⚪️",
        "arrow_right": "➡️", "arrow_up": "⬆️", "arrow_down": "⬇️", "art": "🎨", "books": "📚", "camera": "📷", "chart_with_upwards_trend": "📈", "smile": "😄", "wave": "👋", "pray": "🙏", "clap": "👏",
    ]

    /// An address; `#12` with an optional repository before it; `@someone`; `:emoji:`; a commit.
    private static let automatic = try! NSRegularExpression(pattern: #"(https?://[^\s<>"'\]]+)|(?<![\w/&#@.-])([A-Za-z0-9][\w.-]*/[\w.-]+)?#(\d{1,9})(?![\w-])|(?<![\w/@.`-])@([A-Za-z0-9][A-Za-z0-9-]{0,38})(?![\w@/])|:([a-z0-9_+-]{1,40}):|(?<![\w/-])([0-9a-f]{40})(?![\w-])"#)

    private static func link(_ s: String, host: String, repo: String?) -> String {
        guard s.contains(where: { "#@:".contains($0) }) || s.count >= 40 else { return s }
        let ns = s as NSString
        var out = "", last = 0
        for m in automatic.matches(in: s, range: NSRange(location: 0, length: ns.length)) {
            func group(_ i: Int) -> String? { m.range(at: i).location == NSNotFound ? nil : ns.substring(with: m.range(at: i)) }
            let whole = ns.substring(with: m.range)
            var new = whole
            if var url = group(1) {
                var tail = ""
                // Punctuation after an address belongs to the sentence; a bracket only when unpaired.
                while let c = url.last, ".,;:!?*_~".contains(c) || (c == ")" && url.filter { $0 == ")" }.count > url.filter { $0 == "(" }.count) { tail = String(url.removeLast()) + tail }
                new = "[\(shortTitle(url, repo: repo))](\(url))" + tail
            } else if let n = group(3) {
                if let r = group(2) ?? repo { new = "[\(group(2) ?? "")#\(n)](\(host)/\(r)/issues/\(n))" }
            } else if let who = group(4) {
                new = "[@\(who)](\(host)/\(who))"
            } else if let name = group(5) {
                new = emoji[name] ?? whole
            } else if let sha = group(6), let repo {
                new = "[\(sha.prefix(7))](\(host)/\(repo)/commit/\(sha))"
            }
            out += ns.substring(with: NSRange(location: last, length: m.range.location - last)) + new
            last = NSMaxRange(m.range)
        }
        return out + ns.substring(from: last)
    }

    /// GitHub shows its own addresses short: `#12`, `owner/repo#12`, a commit's first letters.
    private static func shortTitle(_ url: String, repo: String?) -> String {
        if let m = url.wholeMatch(of: /https:\/\/github\.com\/([\w.-]+\/[\w.-]+)\/(?:pull|issues)\/(\d+)(#.*)?/) {
            return (String(m.1) == repo ? "" : String(m.1)) + "#\(m.2)" + (m.3 == nil ? "" : " (comment)")
        }
        if let m = url.wholeMatch(of: /https:\/\/github\.com\/([\w.-]+\/[\w.-]+)\/commit\/([0-9a-f]{7})[0-9a-f]*/) {
            return (String(m.1) == repo ? "" : "\(m.1)@") + String(m.2)
        }
        return url.replacing(/([_*~`])/) { "\\\($0.1)" }
    }
}
