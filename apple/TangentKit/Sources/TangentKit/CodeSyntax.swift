import Foundation

// Syntax and structural highlighting for the diff viewer (wave 24 `diff-viewer`): a small
// per-line lexer (keywords, strings, comments, numbers, types, calls) for common languages,
// token-level diffs that mark exactly what changed inside a line (REV-19), and the code
// themes with their light and dark variants (REV-25, REV-26).

// MARK: - Languages

public enum CodeLanguage: String, Sendable, Equatable {
    case swift, rust, javascript, python, go, ruby, cFamily, shell, json, yaml, toml, sql, css, html, markdown, plain

    public static func of(_ path: String) -> CodeLanguage {
        let name = path.split(separator: "/").last.map(String.init) ?? path
        if name == "Dockerfile" || name == "Makefile" { return .shell }
        let ext = name.contains(".") ? String(name.split(separator: ".").last ?? "").lowercased() : ""
        switch ext {
        case "swift": return .swift
        case "rs": return .rust
        case "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts": return .javascript
        case "py", "pyi": return .python
        case "go": return .go
        case "rb", "rake": return .ruby
        case "c", "h", "cc", "cpp", "hpp", "m", "mm", "java", "kt", "kts", "cs", "scala", "dart", "php": return .cFamily
        case "sh", "bash", "zsh", "fish": return .shell
        case "json", "jsonc": return .json
        case "yml", "yaml": return .yaml
        case "toml", "ini", "cfg": return .toml
        case "sql": return .sql
        case "css", "scss", "less": return .css
        case "html", "htm", "xml", "svg", "vue", "svelte": return .html
        case "md", "markdown", "mdx": return .markdown
        default: return .plain
        }
    }

    var lineComment: [String] {
        switch self {
        case .swift, .rust, .javascript, .go, .cFamily, .css: ["//"]
        case .python, .ruby, .shell, .yaml, .toml: ["#"]
        case .sql: ["--"]
        default: []
        }
    }

    var blockComments: Bool { [.swift, .rust, .javascript, .go, .cFamily, .css, .sql].contains(self) }

    var keywords: Set<String> {
        switch self {
        case .swift: ["func", "let", "var", "if", "else", "guard", "return", "struct", "class", "enum", "protocol", "extension", "import", "for", "in", "while", "switch", "case", "default", "break", "continue", "self", "Self", "init", "deinit", "public", "private", "fileprivate", "internal", "static", "final", "override", "mutating", "throws", "throw", "try", "await", "async", "do", "catch", "nil", "true", "false", "where", "some", "any", "inout", "defer", "typealias", "associatedtype", "lazy", "weak", "unowned", "is", "as", "repeat", "nonisolated", "actor"]
        case .rust: ["fn", "let", "mut", "if", "else", "match", "return", "struct", "enum", "impl", "trait", "pub", "use", "mod", "crate", "self", "Self", "super", "for", "in", "while", "loop", "break", "continue", "const", "static", "async", "await", "move", "ref", "where", "type", "dyn", "unsafe", "as", "true", "false", "Some", "None", "Ok", "Err"]
        case .javascript: ["function", "const", "let", "var", "if", "else", "return", "class", "extends", "import", "export", "from", "default", "for", "of", "in", "while", "switch", "case", "break", "continue", "new", "this", "typeof", "instanceof", "async", "await", "try", "catch", "finally", "throw", "null", "undefined", "true", "false", "interface", "type", "enum", "implements", "public", "private", "protected", "readonly", "as", "yield", "void", "delete"]
        case .python: ["def", "class", "if", "elif", "else", "return", "import", "from", "as", "for", "in", "while", "try", "except", "finally", "raise", "with", "lambda", "yield", "pass", "break", "continue", "None", "True", "False", "and", "or", "not", "is", "global", "nonlocal", "async", "await", "self"]
        case .go: ["func", "package", "import", "var", "const", "type", "struct", "interface", "if", "else", "for", "range", "return", "switch", "case", "default", "go", "defer", "chan", "map", "select", "break", "continue", "nil", "true", "false"]
        case .ruby: ["def", "end", "class", "module", "if", "elsif", "else", "unless", "return", "do", "while", "until", "for", "in", "yield", "self", "nil", "true", "false", "require", "begin", "rescue", "ensure", "then", "case", "when"]
        case .cFamily: ["int", "char", "void", "float", "double", "long", "short", "unsigned", "signed", "bool", "struct", "class", "enum", "union", "typedef", "const", "static", "extern", "if", "else", "for", "while", "do", "return", "switch", "case", "default", "break", "continue", "new", "delete", "this", "public", "private", "protected", "virtual", "override", "namespace", "using", "template", "typename", "true", "false", "null", "nullptr", "import", "package", "final", "fun", "val", "var", "interface", "extends", "implements", "throws", "throw", "try", "catch", "when", "object", "data"]
        case .shell: ["if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "case", "esac", "function", "return", "export", "local", "set", "echo", "exit"]
        case .sql: ["select", "from", "where", "insert", "into", "update", "delete", "create", "table", "alter", "drop", "join", "left", "right", "inner", "outer", "on", "and", "or", "not", "null", "values", "set", "group", "by", "order", "limit", "as", "index", "primary", "key", "default", "integer", "text", "references", "exists", "if"]
        case .json, .yaml, .toml: ["true", "false", "null"]
        default: []
        }
    }
}

// MARK: - Tokens

public enum SyntaxKind: String, Sendable, Equatable {
    case plain, keyword, string, comment, number, type, function, attribute, punctuation, whitespace
}

/// One piece of a line; a line's tokens joined give the line back.
public struct SyntaxToken: Equatable, Sendable {
    public var text: String
    public var kind: SyntaxKind
}

public enum SyntaxLexer {
    /// The line in tokens. Each line is read on its own: a block comment that opened on an
    /// earlier line isn't known here.
    public static func tokens(_ line: String, _ lang: CodeLanguage) -> [SyntaxToken] {
        let c = Array(line)
        var out: [SyntaxToken] = []
        var i = 0
        let keywords = lang.keywords
        let caseInsensitive = lang == .sql
        func push(_ from: Int, _ to: Int, _ k: SyntaxKind) { if to > from { out.append(SyntaxToken(text: String(c[from..<to]), kind: k)) } }
        func starts(_ s: String, at j: Int) -> Bool {
            let p = Array(s)
            return j + p.count <= c.count && Array(c[j..<j + p.count]) == p
        }
        // Markdown and plain text: words and spaces only.
        if lang == .markdown || lang == .plain {
            func word(_ ch: Character) -> Bool { ch.isLetter || ch.isNumber || ch == "_" }
            while i < c.count {
                let j = i
                if c[i].isWhitespace {
                    while i < c.count, c[i].isWhitespace { i += 1 }
                    push(j, i, .whitespace)
                } else if word(c[i]) {
                    while i < c.count, word(c[i]) { i += 1 }
                    push(j, i, .plain)
                } else {
                    i += 1
                    push(j, i, .punctuation)
                }
            }
            return out
        }
        while i < c.count {
            let ch = c[i]
            let start = i
            if ch.isWhitespace {
                while i < c.count, c[i].isWhitespace { i += 1 }
                push(start, i, .whitespace); continue
            }
            if lang.lineComment.contains(where: { starts($0, at: i) }) {
                push(i, c.count, .comment); return out
            }
            if lang.blockComments, starts("/*", at: i) {
                var j = i + 2
                while j < c.count, !starts("*/", at: j) { j += 1 }
                j = min(c.count, j + 2)
                push(i, j, .comment); i = j; continue
            }
            if lang == .html, starts("<!--", at: i) {
                var j = i + 4
                while j < c.count, !starts("-->", at: j) { j += 1 }
                j = min(c.count, j + 3)
                push(i, j, .comment); i = j; continue
            }
            if ch == "\"" || ch == "`" || (ch == "'" && quoteIsString(c, i, lang)) {
                var j = i + 1
                while j < c.count, c[j] != ch { j += c[j] == "\\" ? 2 : 1 }
                j = min(c.count, j + 1)
                push(i, j, .string); i = j; continue
            }
            if ch.isNumber {
                while i < c.count, c[i].isNumber || c[i].isLetter || c[i] == "_" || (c[i] == "." && i + 1 < c.count && c[i + 1].isNumber) { i += 1 }
                push(start, i, .number); continue
            }
            if ch == "@" || (ch == "#" && lang == .rust && i + 1 < c.count && (c[i + 1] == "[" || c[i + 1] == "!")) {
                if ch == "#" {
                    var j = i
                    while j < c.count, c[j] != "]" { j += 1 }
                    j = min(c.count, j + 1)
                    push(i, j, .attribute); i = j; continue
                }
                i += 1
                while i < c.count, c[i].isLetter || c[i].isNumber || c[i] == "_" { i += 1 }
                push(start, i, .attribute); continue
            }
            if ch.isLetter || ch == "_" || ch == "$" {
                while i < c.count, c[i].isLetter || c[i].isNumber || c[i] == "_" || c[i] == "$" { i += 1 }
                let word = String(c[start..<i])
                var k = SyntaxKind.plain
                if keywords.contains(caseInsensitive ? word.lowercased() : word) { k = .keyword }
                else if lang == .rust, i < c.count, c[i] == "!" { k = .function }
                else {
                    var j = i
                    while j < c.count, c[j] == " " { j += 1 }
                    if j < c.count, c[j] == "(" { k = .function }
                    else if word.first?.isUppercase == true { k = .type }
                }
                push(start, i, k); continue
            }
            i += 1
            push(start, i, .punctuation)
        }
        return out
    }

    /// `'` opens a string, unless it's a Rust lifetime (`'a`) with no closing quote close by.
    private static func quoteIsString(_ c: [Character], _ i: Int, _ lang: CodeLanguage) -> Bool {
        guard lang == .rust || lang == .swift else { return true }
        if lang == .swift { return false }
        let close = c[(i + 1)...].prefix(4).firstIndex(of: "'")
        return close != nil
    }
}

// MARK: - Structural highlighting (REV-19)

/// A piece of a diff line to draw: its text, syntax kind, and whether structural highlighting
/// marks it as changed.
public struct CodeSegment: Equatable, Sendable {
    public var text: String
    public var kind: SyntaxKind
    public var changed: Bool
}

public enum TokenDiff {
    /// Lines whose tokens share less than this much of their text are treated as unrelated
    /// rewrites: nothing inside them is singled out.
    public static let minSimilarity = 0.3
    static let maxTokens = 400

    /// Which tokens of `old` and `new` changed, by a longest common subsequence over token
    /// texts. Nil when the lines are too different to compare usefully.
    public static func compare(old: [SyntaxToken], new: [SyntaxToken]) -> (old: [Bool], new: [Bool])? {
        let (n, m) = (old.count, new.count)
        guard n > 0, m > 0, n <= maxTokens, m <= maxTokens else { return nil }
        var dp = Array(repeating: Array(repeating: 0, count: m + 1), count: n + 1)
        for i in stride(from: n - 1, through: 0, by: -1) {
            for j in stride(from: m - 1, through: 0, by: -1) {
                dp[i][j] = old[i].text == new[j].text ? dp[i + 1][j + 1] + 1 : max(dp[i + 1][j], dp[i][j + 1])
            }
        }
        var oc = Array(repeating: true, count: n), nc = Array(repeating: true, count: m)
        var i = 0, j = 0
        while i < n, j < m {
            if old[i].text == new[j].text { oc[i] = false; nc[j] = false; i += 1; j += 1 }
            else if dp[i + 1][j] >= dp[i][j + 1] { i += 1 } else { j += 1 }
        }
        let kept = zip(old, oc).filter { !$0.1 && $0.0.kind != .whitespace }.reduce(0) { $0 + $1.0.text.count }
        let total = max(old.filter { $0.kind != .whitespace }.reduce(0) { $0 + $1.text.count }, new.filter { $0.kind != .whitespace }.reduce(0) { $0 + $1.text.count })
        guard total > 0, Double(kept) / Double(total) >= minSimilarity else { return nil }
        // Whitespace between two changed tokens reads as part of the change.
        func fill(_ toks: [SyntaxToken], _ flags: inout [Bool]) {
            for k in toks.indices where toks[k].kind == .whitespace {
                flags[k] = k > 0 && k < toks.count - 1 && flags[k - 1] && flags[k + 1]
            }
        }
        fill(old, &oc); fill(new, &nc)
        return (oc, nc)
    }

    /// How much two token lists share: the common tokens' text over the longer line's text
    /// (whitespace not counted).
    public static func similarity(_ a: [SyntaxToken], _ b: [SyntaxToken]) -> Double {
        let (n, m) = (a.count, b.count)
        guard n > 0, m > 0, n <= maxTokens, m <= maxTokens else { return 0 }
        var dp = Array(repeating: Array(repeating: 0, count: m + 1), count: n + 1)
        for i in stride(from: n - 1, through: 0, by: -1) {
            for j in stride(from: m - 1, through: 0, by: -1) {
                let w = a[i].kind == .whitespace ? 0 : a[i].text.count
                dp[i][j] = a[i].text == b[j].text ? dp[i + 1][j + 1] + w : max(dp[i + 1][j], dp[i][j + 1])
            }
        }
        let total = max(a.filter { $0.kind != .whitespace }.reduce(0) { $0 + $1.text.count }, b.filter { $0.kind != .whitespace }.reduce(0) { $0 + $1.text.count })
        return total == 0 ? 0 : Double(dp[0][0]) / Double(total)
    }

    /// The removed and added lines of a hunk to compare token by token. In each run of removed
    /// lines followed by added lines, lines are matched in order to the most similar line on
    /// the other side (a monotonic best alignment); lines too different to compare stay
    /// unmatched and are drawn whole.
    public static func pairs(_ hunk: DiffHunk, language: CodeLanguage = .plain) -> [(removed: DiffLineItem, added: DiffLineItem)] {
        var out: [(DiffLineItem, DiffLineItem)] = []
        var removed: [DiffLineItem] = [], added: [DiffLineItem] = []
        func flush() {
            defer { removed = []; added = [] }
            guard !removed.isEmpty, !added.isEmpty else { return }
            let (n, m) = (removed.count, added.count)
            guard n * m <= 2500 else {
                for k in 0..<min(n, m) { out.append((removed[k], added[k])) }
                return
            }
            let rt = removed.map { SyntaxLexer.tokens($0.text, language) }, at = added.map { SyntaxLexer.tokens($0.text, language) }
            var sim = Array(repeating: Array(repeating: 0.0, count: m), count: n)
            for i in 0..<n { for j in 0..<m { let v = similarity(rt[i], at[j]); sim[i][j] = v >= minSimilarity ? v : 0 } }
            var best = Array(repeating: Array(repeating: 0.0, count: m + 1), count: n + 1)
            for i in stride(from: n - 1, through: 0, by: -1) {
                for j in stride(from: m - 1, through: 0, by: -1) {
                    best[i][j] = max(best[i + 1][j], best[i][j + 1], sim[i][j] > 0 ? best[i + 1][j + 1] + sim[i][j] : 0)
                }
            }
            var i = 0, j = 0
            while i < n, j < m {
                if sim[i][j] > 0, best[i][j] == best[i + 1][j + 1] + sim[i][j] { out.append((removed[i], added[j])); i += 1; j += 1 }
                else if best[i + 1][j] >= best[i][j + 1] { i += 1 } else { j += 1 }
            }
        }
        for l in hunk.lines {
            switch l.kind {
            case .removed:
                if !added.isEmpty { flush() }
                removed.append(l)
            case .added: added.append(l)
            case .context: flush()
            }
        }
        flush()
        return out
    }

    /// Every line of a file as segments: syntax kinds always, and with `structural` on, the
    /// tokens that changed between paired removed and added lines.
    public static func segments(_ file: DiffFile, structural: Bool) -> [Int: [CodeSegment]] {
        let lang = file.language
        var tokens: [Int: [SyntaxToken]] = [:]
        var changed: [Int: [Bool]] = [:]
        for h in file.hunks {
            for l in h.lines { tokens[l.id] = SyntaxLexer.tokens(l.text, lang) }
            guard structural else { continue }
            for (r, a) in pairs(h, language: lang) {
                guard let o = tokens[r.id], let n = tokens[a.id], let cmp = compare(old: o, new: n) else { continue }
                changed[r.id] = cmp.old
                changed[a.id] = cmp.new
            }
        }
        var out: [Int: [CodeSegment]] = [:]
        for (id, toks) in tokens {
            let flags = changed[id]
            out[id] = toks.enumerated().map { k, t in CodeSegment(text: t.text, kind: t.kind, changed: flags?[k] ?? false) }
        }
        return out
    }
}

// MARK: - Themes (REV-25, REV-26)

public struct ThemeColor: Equatable, Sendable {
    public var rgb: UInt32
    public var alpha: Double
    public init(_ rgb: UInt32, _ alpha: Double = 1) { self.rgb = rgb; self.alpha = alpha }

    /// Hue in degrees (0-360) and saturation (0-1), for checks.
    public var hueSaturation: (Double, Double) {
        let r = Double((rgb >> 16) & 0xFF) / 255, g = Double((rgb >> 8) & 0xFF) / 255, b = Double(rgb & 0xFF) / 255
        let mx = max(r, g, b), mn = min(r, g, b), d = mx - mn
        guard d > 0 else { return (0, 0) }
        var h: Double
        if mx == r { h = ((g - b) / d).truncatingRemainder(dividingBy: 6) } else if mx == g { h = (b - r) / d + 2 } else { h = (r - g) / d + 4 }
        h *= 60
        if h < 0 { h += 360 }
        return (h, mx == 0 ? 0 : d / mx)
    }
}

public struct CodeThemeColors: Equatable, Sendable {
    public var background: ThemeColor
    public var text: ThemeColor
    public var gutterText: ThemeColor
    public var keyword: ThemeColor
    public var string: ThemeColor
    public var comment: ThemeColor
    public var number: ThemeColor
    public var type: ThemeColor
    public var function: ThemeColor
    public var attribute: ThemeColor
    public var punctuation: ThemeColor
    /// Added and removed lines: the line's tint, the marker bar, and a changed token's tint.
    public var added: ThemeColor
    public var removed: ThemeColor
    public var addedLine: ThemeColor
    public var removedLine: ThemeColor
    public var addedToken: ThemeColor
    public var removedToken: ThemeColor

    public func color(_ k: SyntaxKind) -> ThemeColor {
        switch k {
        case .keyword: keyword
        case .string: string
        case .comment: comment
        case .number: number
        case .type: type
        case .function: function
        case .attribute: attribute
        case .punctuation: punctuation
        case .plain, .whitespace: text
        }
    }
}

public enum CodeTheme: String, CaseIterable, Sendable {
    /// Tangent's palette on the app's own background.
    case tangent
    /// Cool blues and slate on paper white / ink.
    case quartz
    /// Warm amber and rust on cream / charcoal.
    case ember
    /// Blue for additions, orange for removals: no red and green to tell apart (REV-26).
    case colorblind

    public var title: String {
        switch self {
        case .tangent: "Tangent"
        case .quartz: "Quartz"
        case .ember: "Ember"
        case .colorblind: "Colorblind"
        }
    }

    /// "Use theme background" applies (the theme has its own background colours).
    public var hasBackground: Bool { self != .tangent }
    /// "Show diagonal lines" applies.
    public var supportsDiagonalLines: Bool { self == .tangent || self == .colorblind }

    public func colors(dark: Bool) -> CodeThemeColors {
        func t(_ light: UInt32, _ darkV: UInt32) -> ThemeColor { ThemeColor(dark ? darkV : light) }
        func a(_ light: UInt32, _ darkV: UInt32, _ alpha: Double) -> ThemeColor { ThemeColor(dark ? darkV : light, alpha) }
        switch self {
        case .tangent:
            return CodeThemeColors(
                background: t(0xFBFBFC, 0x141416), text: t(0x2A2B2E, 0xD9DADC), gutterText: t(0xA2A3A7, 0x5E5F64),
                keyword: t(0x7A3FC2, 0xC79BFF), string: t(0x1F7A55, 0x7CCB9E), comment: t(0x8E9096, 0x6E7076), number: t(0xB25E09, 0xF0A35E),
                type: t(0x2F5FBF, 0x8DB4FF), function: t(0x5B66D1, 0x9EA6F0), attribute: t(0xA3456E, 0xE48DB4), punctuation: t(0x5A5B5D, 0x9E9EA1),
                added: t(0x2F9E6E, 0x3FBF85), removed: t(0xD9484D, 0xF06A6F),
                addedLine: a(0x2F9E6E, 0x3FBF85, dark ? 0.12 : 0.10), removedLine: a(0xD9484D, 0xF06A6F, dark ? 0.12 : 0.09),
                addedToken: a(0x2F9E6E, 0x3FBF85, dark ? 0.32 : 0.26), removedToken: a(0xD9484D, 0xF06A6F, dark ? 0.32 : 0.24))
        case .quartz:
            return CodeThemeColors(
                background: t(0xF6F8FB, 0x0E1420), text: t(0x1E2A3A, 0xD5DEEA), gutterText: t(0x93A1B5, 0x52627A),
                keyword: t(0x2350B8, 0x7FA7FF), string: t(0x0E7C86, 0x67D1D9), comment: t(0x8796AA, 0x5E6E86), number: t(0x8A4BD6, 0xBF95FF),
                type: t(0x1E6AA8, 0x74B6EE), function: t(0x3346A8, 0x9AAEFF), attribute: t(0x7256C9, 0xA996F0), punctuation: t(0x4D5B70, 0x8C9AAE),
                added: t(0x1F8F6A, 0x46C59A), removed: t(0xC4473F, 0xEA7068),
                addedLine: a(0x1F8F6A, 0x46C59A, 0.10), removedLine: a(0xC4473F, 0xEA7068, 0.09),
                addedToken: a(0x1F8F6A, 0x46C59A, 0.28), removedToken: a(0xC4473F, 0xEA7068, 0.26))
        case .ember:
            return CodeThemeColors(
                background: t(0xFBF7F1, 0x1A1714), text: t(0x3A2E25, 0xE6DDD3), gutterText: t(0xB0A190, 0x6F6357),
                keyword: t(0xB5462A, 0xF08A6A), string: t(0x6E7D1E, 0xC2D16A), comment: t(0xA49686, 0x7D7064), number: t(0xC27A12, 0xF2B45C),
                type: t(0x8C4A1E, 0xE0A070), function: t(0x9E3D5C, 0xE88AA8), attribute: t(0x7A5BA6, 0xB79BDF), punctuation: t(0x6B5B4E, 0xA89A8C),
                added: t(0x4E8A3A, 0x86C46E), removed: t(0xC2402E, 0xF0705C),
                addedLine: a(0x4E8A3A, 0x86C46E, 0.11), removedLine: a(0xC2402E, 0xF0705C, 0.10),
                addedToken: a(0x4E8A3A, 0x86C46E, 0.28), removedToken: a(0xC2402E, 0xF0705C, 0.26))
        case .colorblind:
            // Okabe and Ito's colour-blind-safe set: blue and orange carry the diff.
            return CodeThemeColors(
                background: t(0xFAFAF8, 0x121212), text: t(0x222222, 0xE2E2E2), gutterText: t(0x9A9A9A, 0x666666),
                keyword: t(0x0072B2, 0x56B4E9), string: t(0x8A6A00, 0xF0E442), comment: t(0x8A8A8A, 0x7A7A7A), number: t(0xCC79A7, 0xCC79A7),
                type: t(0x005A8C, 0x7FC6EE), function: t(0x00557F, 0x9CD3F2), attribute: t(0x8E4F7A, 0xD9A0C4), punctuation: t(0x555555, 0xA0A0A0),
                added: t(0x0072B2, 0x56B4E9), removed: t(0xD55E00, 0xE69F00),
                addedLine: a(0x0072B2, 0x56B4E9, 0.11), removedLine: a(0xD55E00, 0xE69F00, 0.11),
                addedToken: a(0x0072B2, 0x56B4E9, 0.30), removedToken: a(0xD55E00, 0xE69F00, 0.30))
        }
    }
}

public enum CodeFontSize: String, CaseIterable, Sendable {
    case small, `default`, large, larger
    public var points: Double {
        switch self {
        case .small: 11
        case .default: 12
        case .large: 13
        case .larger: 14
        }
    }
    public var title: String { self == .default ? "Default" : rawValue.prefix(1).uppercased() + rawValue.dropFirst() }
}

public enum CodeLineSpacing: String, CaseIterable, Sendable {
    case compact, `default`, relaxed
    /// Line height as a multiple of the text size.
    public var lineHeight: Double {
        switch self {
        case .compact: 1.35
        case .default: 1.6
        case .relaxed: 1.9
        }
    }
    public var title: String { rawValue.prefix(1).uppercased() + rawValue.dropFirst() }
}

/// My code theme preferences (`user_settings`, REV-25 / REV-26), resolved.
public struct CodeThemePrefs: Equatable, Sendable {
    public var light: CodeTheme
    public var dark: CodeTheme
    public var fontSize: CodeFontSize
    public var spacing: CodeLineSpacing
    public var themeBackground: Bool
    public var diagonalLines: Bool

    public init(_ s: UserSettings) {
        light = CodeTheme(rawValue: s.codeLightTheme) ?? .tangent
        dark = CodeTheme(rawValue: s.codeDarkTheme) ?? .tangent
        fontSize = CodeFontSize(rawValue: s.codeFontSize) ?? .default
        spacing = CodeLineSpacing(rawValue: s.codeLineSpacing) ?? .default
        themeBackground = s.codeThemeBackground
        diagonalLines = s.codeDiagonalLines
    }

    public func theme(dark isDark: Bool) -> CodeTheme { isDark ? dark : light }
    /// Whether the theme's own background shows (only themes that have one).
    public func usesBackground(dark isDark: Bool) -> Bool { themeBackground && theme(dark: isDark).hasBackground }
    /// Whether added and removed lines get diagonal lines (only themes that offer them).
    public func showsDiagonalLines(dark isDark: Bool) -> Bool { diagonalLines && theme(dark: isDark).supportsDiagonalLines }
}
