import Foundation

// File categories for the diff viewer (wave 24 `diff-viewer`, REV-22): a repository's
// `.gitattributes` tags files as tests, documentation, generated code and so on, so the diff
// can group files by type and the line totals can count implementation only (REV-09).
//
// Attributes read: `review-implementation`, `review-test`, `review-documentation`,
// `review-generated`, `review-agent-guidance`, `review-localization`, `review-assets` (the
// names repositories already use for this), and GitHub's `linguist-generated` and
// `linguist-documentation`. `attr` or `attr=true` adds a category, `-attr` or `attr=false`
// removes it, `!attr` forgets it. Matching follows git: a pattern without a slash matches a
// file name at any depth, one with a slash matches from the repository root, `**` spans
// folders, and later lines win. Built-in rules (lock files, `tests/`, `*.md`, images…) come
// first, so a repository's own lines override them.

public enum FileCategory: String, CaseIterable, Sendable, Equatable {
    case implementation, test, documentation, generated, agentGuidance, localization, assets

    public var title: String {
        switch self {
        case .implementation: "Implementation"
        case .test: "Tests"
        case .documentation: "Documentation"
        case .generated: "Generated"
        case .agentGuidance: "Agent guidance"
        case .localization: "Localization"
        case .assets: "Assets"
        }
    }

    /// The attribute that sets it.
    public var attribute: String {
        switch self {
        case .implementation: "review-implementation"
        case .test: "review-test"
        case .documentation: "review-documentation"
        case .generated: "review-generated"
        case .agentGuidance: "review-agent-guidance"
        case .localization: "review-localization"
        case .assets: "review-assets"
        }
    }

    /// GitHub's attributes that mean the same.
    static let linguist: [String: FileCategory] = ["linguist-generated": .generated, "linguist-documentation": .documentation]

    /// Group order in "File type" grouping.
    public static let order: [FileCategory] = [.implementation, .test, .documentation, .agentGuidance, .localization, .assets, .generated]
}

/// A file's categories.
public struct FileCategories: Equatable, Sendable {
    public var tags: Set<FileCategory>

    /// Counted in the line totals: tagged implementation, or tagged nothing else.
    public var isImplementation: Bool { tags.contains(.implementation) || tags.isEmpty }

    /// The group it shows under.
    public var primary: FileCategory {
        if isImplementation { return .implementation }
        return FileCategory.order.first { tags.contains($0) } ?? .implementation
    }
}

public struct GitAttributes: Equatable, Sendable {
    public enum Value: Equatable, Sendable { case set, unset, unspecified }

    struct Rule: Equatable, Sendable {
        var pattern: String
        var regex: String
        var basename: Bool
        var attrs: [(String, Value)]

        static func == (a: Rule, b: Rule) -> Bool { a.pattern == b.pattern && a.attrs.map(\.0) == b.attrs.map(\.0) && a.attrs.map(\.1) == b.attrs.map(\.1) }
    }

    var rules: [Rule]

    /// The built-in rules, then `text` (a repository's `.gitattributes`; nil when it has none).
    public init(_ text: String?, defaults: Bool = true) {
        rules = (defaults ? Self.parse(Self.builtIn) : []) + Self.parse(text ?? "")
    }

    /// What the built-in rules alone say.
    public static let standard = GitAttributes(nil)

    /// An attribute's state for `path` (the last matching line that mentions it).
    public func value(_ attribute: String, for path: String) -> Value {
        var v = Value.unspecified
        let name = path.split(separator: "/").last.map(String.init) ?? path
        for r in rules {
            guard let a = r.attrs.last(where: { $0.0 == attribute }) else { continue }
            if Self.matches(r, path: path, name: name) { v = a.1 }
        }
        return v
    }

    public func categories(for path: String) -> FileCategories {
        let name = path.split(separator: "/").last.map(String.init) ?? path
        var state: [String: Value] = [:]
        for r in rules where Self.matches(r, path: path, name: name) {
            for (k, v) in r.attrs { state[k] = v }
        }
        var set = Set<FileCategory>()
        for c in FileCategory.allCases where state[c.attribute] == .set { set.insert(c) }
        for (attr, c) in FileCategory.linguist where state[attr] == .set { set.insert(c) }
        // `linguist-generated=false` takes a file out of generated even when a built-in rule put it there.
        for (attr, c) in FileCategory.linguist where state[attr] == .unset && state[c.attribute] != .set { set.remove(c) }
        return FileCategories(tags: set)
    }

    // MARK: Parsing

    static func parse(_ text: String) -> [Rule] {
        var out: [Rule] = []
        for raw in text.split(whereSeparator: \.isNewline) {
            let line = raw.trimmingCharacters(in: .whitespaces)
            guard !line.isEmpty, !line.hasPrefix("#"), !line.hasPrefix("[attr]") else { continue }
            var fields = tokens(line)
            guard !fields.isEmpty else { continue }
            var pattern = fields.removeFirst()
            // Negative patterns are not allowed in .gitattributes; directory patterns never match files.
            guard !pattern.hasPrefix("!"), !pattern.hasSuffix("/") else { continue }
            var attrs: [(String, Value)] = []
            for f in fields {
                if f.hasPrefix("-") { attrs.append((String(f.dropFirst()), .unset)) }
                else if f.hasPrefix("!") { attrs.append((String(f.dropFirst()), .unspecified)) }
                else if let eq = f.firstIndex(of: "=") {
                    let value = f[f.index(after: eq)...].lowercased()
                    attrs.append((String(f[..<eq]), value == "false" ? .unset : .set))
                } else { attrs.append((f, .set)) }
            }
            guard !attrs.isEmpty else { continue }
            let anchored = pattern.dropLast().contains("/") || pattern.hasPrefix("/")
            if pattern.hasPrefix("/") { pattern.removeFirst() }
            out.append(Rule(pattern: pattern, regex: "^" + regex(pattern) + "$", basename: !anchored, attrs: attrs))
        }
        return out
    }

    /// Whitespace-separated fields; a leading `"…"` pattern may hold spaces.
    static func tokens(_ line: String) -> [String] {
        var out: [String] = []
        var s = Substring(line)
        if s.hasPrefix("\""), let end = s.dropFirst().firstIndex(of: "\"") {
            out.append(String(s[s.index(after: s.startIndex)..<end]))
            s = s[s.index(after: end)...]
        }
        out += s.split(whereSeparator: { $0 == " " || $0 == "\t" }).map(String.init)
        return out
    }

    /// A glob as a regular expression: `*` and `?` stay inside one folder, `**/` is any number
    /// of folders, a trailing `/**` everything inside.
    static func regex(_ glob: String) -> String {
        var out = ""
        let c = Array(glob)
        var i = 0
        while i < c.count {
            let ch = c[i]
            if ch == "*" {
                if i + 1 < c.count, c[i + 1] == "*" {
                    let atStart = i == 0 || c[i - 1] == "/"
                    let slashAfter = i + 2 < c.count && c[i + 2] == "/"
                    let atEnd = i + 2 == c.count
                    if atStart && slashAfter { out += "(?:.*/)?"; i += 3; continue }
                    if atStart && atEnd { out += ".*"; i += 2; continue }
                    out += "[^/]*"; i += 2; continue
                }
                out += "[^/]*"
            } else if ch == "?" {
                out += "[^/]"
            } else if ch == "[" , let close = c[(i + 1)...].firstIndex(of: "]") {
                var cls = String(c[(i + 1)..<close])
                if cls.hasPrefix("!") { cls = "^" + cls.dropFirst() }
                out += "[" + cls.replacingOccurrences(of: "\\", with: "\\\\") + "]"
                i = close
            } else if ch == "\\", i + 1 < c.count {
                out += NSRegularExpression.escapedPattern(for: String(c[i + 1]))
                i += 1
            } else {
                out += NSRegularExpression.escapedPattern(for: String(ch))
            }
            i += 1
        }
        return out
    }

    nonisolated(unsafe) private static var compiled: [String: NSRegularExpression] = [:]
    private static let lock = NSLock()

    static func matches(_ r: Rule, path: String, name: String) -> Bool {
        lock.lock()
        let re: NSRegularExpression?
        if let cached = compiled[r.regex] { re = cached } else {
            re = try? NSRegularExpression(pattern: r.regex)
            if let re { compiled[r.regex] = re }
        }
        lock.unlock()
        guard let re else { return false }
        let subject = r.basename ? name : path
        return re.firstMatch(in: subject, range: NSRange(subject.startIndex..., in: subject)) != nil
    }

    /// Tangent's starting point, before a repository's own lines.
    static let builtIn = """
    *.md review-documentation
    *.mdx review-documentation
    *.markdown review-documentation
    *.rst review-documentation
    *.adoc review-documentation
    **/docs/** review-documentation
    **/doc/** review-documentation
    LICENSE* review-documentation
    CHANGELOG* review-documentation
    **/tests/** review-test
    **/test/** review-test
    **/Tests/** review-test
    **/__tests__/** review-test
    **/spec/** review-test
    *.test.* review-test
    *.spec.* review-test
    *_test.* review-test
    *_tests.* review-test
    test_*.py review-test
    *Tests.swift review-test
    *Test.swift review-test
    *Test.java review-test
    *Test.kt review-test
    *.snap review-test review-generated
    Cargo.lock review-generated
    package-lock.json review-generated
    npm-shrinkwrap.json review-generated
    yarn.lock review-generated
    pnpm-lock.yaml review-generated
    bun.lockb review-generated
    bun.lock review-generated
    Package.resolved review-generated
    Podfile.lock review-generated
    Gemfile.lock review-generated
    poetry.lock review-generated
    uv.lock review-generated
    composer.lock review-generated
    go.sum review-generated
    *.pbxproj review-generated
    *.min.js review-generated
    *.min.css review-generated
    *.pb.go review-generated
    *.g.dart review-generated
    AGENTS.md review-agent-guidance -review-documentation
    CLAUDE.md review-agent-guidance -review-documentation
    GEMINI.md review-agent-guidance -review-documentation
    .cursorrules review-agent-guidance
    .cursor/rules/** review-agent-guidance -review-documentation
    .github/copilot-instructions.md review-agent-guidance -review-documentation
    .claude/** review-agent-guidance -review-documentation
    *.strings review-localization
    *.stringsdict review-localization
    *.xcstrings review-localization
    *.po review-localization
    *.pot review-localization
    *.arb review-localization
    *.xliff review-localization
    **/locales/** review-localization
    **/locale/** review-localization
    **/i18n/** review-localization
    *.png review-assets
    *.jpg review-assets
    *.jpeg review-assets
    *.gif review-assets
    *.webp review-assets
    *.svg review-assets
    *.ico review-assets
    *.heic review-assets
    *.ttf review-assets
    *.otf review-assets
    *.woff review-assets
    *.woff2 review-assets
    *.pdf review-assets
    *.mp3 review-assets
    *.wav review-assets
    *.m4a review-assets
    *.aac review-assets
    *.flac review-assets
    *.mp4 review-assets
    *.mov review-assets
    *.webm review-assets
    """
}
