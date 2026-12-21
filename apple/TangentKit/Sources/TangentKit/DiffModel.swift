import Foundation

// The pull request diff viewer's model (wave 24 `diff-viewer`, REV-09 … REV-37), shared by
// the Mac and iOS apps: a unified diff parsed into files, hunks and lines; line totals that
// count implementation only (REV-09); split rows (REV-17); file previews and symlinks
// (REV-35); and the server call (`GET /api/github/pr/{repo}/{n}/changes`, pr_changes.rs).

// MARK: - Files, hunks, lines

public enum DiffFileStatus: String, Sendable, Equatable {
    case added, removed, modified, renamed, copied

    public var title: String {
        switch self {
        case .added: "Added"
        case .removed: "Deleted"
        case .modified: "Modified"
        case .renamed: "Renamed"
        case .copied: "Copied"
        }
    }
}

public struct DiffLineItem: Equatable, Sendable, Identifiable {
    public enum Kind: Sendable, Equatable { case context, added, removed }
    /// Unique within the file.
    public var id: Int
    public var kind: Kind
    /// The line without its `+`, `-` or space.
    public var text: String
    public var oldLine: Int?
    public var newLine: Int?
    /// Followed by `\ No newline at end of file`.
    public var noNewline = false

    public init(id: Int, kind: Kind, text: String, oldLine: Int?, newLine: Int?) {
        self.id = id; self.kind = kind; self.text = text; self.oldLine = oldLine; self.newLine = newLine
    }

    /// The line and side a review comment on this line goes on (GitHub's `line` and `side`).
    public var anchor: (line: Int, side: String)? {
        switch kind {
        case .added, .context: newLine.map { ($0, "RIGHT") }
        case .removed: oldLine.map { ($0, "LEFT") }
        }
    }
}

public struct DiffHunk: Equatable, Sendable, Identifiable {
    public var id: Int
    /// The whole `@@ -a,b +c,d @@ …` line.
    public var header: String
    public var oldStart: Int
    public var oldCount: Int
    public var newStart: Int
    public var newCount: Int
    /// What follows the second `@@`: the enclosing function or type, when git found one.
    public var section: String
    public var lines: [DiffLineItem]
}

public struct DiffFile: Equatable, Sendable, Identifiable {
    public var id: String { path }
    /// The path after the change (before it, for a deleted file).
    public var path: String
    /// The path before a rename or copy.
    public var oldPath: String?
    public var status: DiffFileStatus = .modified
    public var oldMode: String?
    public var newMode: String?
    public var similarity: Int?
    public var isBinary = false
    public var hunks: [DiffHunk] = []

    public init(path: String) { self.path = path }

    public var additions: Int { hunks.reduce(0) { $0 + $1.lines.filter { $0.kind == .added }.count } }
    public var deletions: Int { hunks.reduce(0) { $0 + $1.lines.filter { $0.kind == .removed }.count } }

    /// A symbolic link (git mode 120000) on either side: listed as a file whose content is
    /// where it points (REV-35).
    public var isSymlink: Bool { newMode == "120000" || oldMode == "120000" }
    /// Where the link pointed before and after.
    public var symlinkTarget: (old: String?, new: String?) {
        let lines = hunks.flatMap(\.lines)
        let old = oldMode == "120000" ? lines.first { $0.kind != .added }?.text : nil
        let new = newMode == "120000" ? lines.first { $0.kind != .removed }?.text : nil
        return (old, new)
    }
    /// Only the mode changed (for example, made executable).
    public var modeChange: (old: String, new: String)? {
        guard let o = oldMode, let n = newMode, o != n, status == .modified || status == .renamed else { return nil }
        return (o, n)
    }

    public var name: String { path.split(separator: "/").last.map(String.init) ?? path }
    /// The folder, with its trailing slash ("" at the root).
    public var directory: String {
        guard let i = path.lastIndex(of: "/") else { return "" }
        return String(path[...i])
    }

    public var preview: DiffPreviewKind? { isSymlink ? nil : DiffPreviewKind.of(path) }
    public var language: CodeLanguage { CodeLanguage.of(path) }
}

// MARK: - Parsing

public enum UnifiedDiff {
    /// A unified diff (`git diff`, GitHub's `application/vnd.github.diff`) as files. File
    /// headers (renames, copies, modes, binary markers, `/dev/null`) set each file's status;
    /// hunk counts decide where a hunk ends, so a line starting with `diff ` or `@@` inside a
    /// hunk stays content.
    public static func parse(_ text: String) -> [DiffFile] {
        var files: [DiffFile] = []
        var cur: DiffFile?
        var hunk: DiffHunk?
        var oldNo = 0, newNo = 0, oldLeft = 0, newLeft = 0
        var lineId = 0

        func closeHunk() {
            if let h = hunk { cur?.hunks.append(h) }
            hunk = nil
            oldLeft = 0; newLeft = 0
        }
        func closeFile() {
            closeHunk()
            if let f = cur { files.append(f) }
            cur = nil
            lineId = 0
        }

        let lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        for (index, sub) in lines.enumerated() {
            var line = String(sub)
            if line.hasSuffix("\r") { line.removeLast() }
            if hunk != nil, oldLeft > 0 || newLeft > 0 {
                let first = line.first
                if first == "+" || first == "-" || first == " " || (line.isEmpty && index < lines.count - 1) {
                    let body = line.isEmpty ? "" : String(line.dropFirst())
                    let item: DiffLineItem
                    switch first {
                    case "+":
                        item = DiffLineItem(id: lineId, kind: .added, text: body, oldLine: nil, newLine: newNo)
                        newNo += 1; newLeft -= 1
                    case "-":
                        item = DiffLineItem(id: lineId, kind: .removed, text: body, oldLine: oldNo, newLine: nil)
                        oldNo += 1; oldLeft -= 1
                    default:
                        item = DiffLineItem(id: lineId, kind: .context, text: body, oldLine: oldNo, newLine: newNo)
                        oldNo += 1; newNo += 1; oldLeft -= 1; newLeft -= 1
                    }
                    lineId += 1
                    hunk?.lines.append(item)
                    continue
                }
                if line.hasPrefix("\\") {
                    markNoNewline(&hunk)
                    continue
                }
                // The hunk ended before its counts said: read the line as a header.
                closeHunk()
            }
            if line.hasPrefix("\\"), hunk != nil {
                markNoNewline(&hunk)
                continue
            }
            if line.hasPrefix("diff --git ") {
                closeFile()
                let (a, b) = gitPaths(line)
                var f = DiffFile(path: b ?? a ?? "")
                if let a, let b, a != b { f.oldPath = a }
                cur = f
                continue
            }
            if line.hasPrefix("@@") {
                guard cur != nil else { continue }
                closeHunk()
                let parts = line.split(separator: " ", omittingEmptySubsequences: true)
                guard parts.count >= 3, parts[1].hasPrefix("-"), parts[2].hasPrefix("+") else { continue }
                let (os, oc) = range(parts[1].dropFirst())
                let (ns, nc) = range(parts[2].dropFirst())
                var section = ""
                if let r = line.range(of: "@@", range: line.index(line.startIndex, offsetBy: 2)..<line.endIndex) {
                    section = String(line[r.upperBound...]).trimmingCharacters(in: .whitespaces)
                }
                hunk = DiffHunk(id: cur?.hunks.count ?? 0, header: line, oldStart: os, oldCount: oc, newStart: ns, newCount: nc, section: section, lines: [])
                oldNo = os; newNo = ns; oldLeft = oc; newLeft = nc
                continue
            }
            guard cur != nil else { continue }
            header(line, into: &cur!)
        }
        closeFile()
        return files
    }

    private static func markNoNewline(_ hunk: inout DiffHunk?) {
        guard var h = hunk, !h.lines.isEmpty else { return }
        h.lines[h.lines.count - 1].noNewline = true
        hunk = h
    }

    private static func range(_ s: Substring) -> (Int, Int) {
        let p = s.split(separator: ",")
        return (Int(p.first ?? "") ?? 0, p.count > 1 ? Int(p[1]) ?? 1 : 1)
    }

    /// `diff --git a/x b/y` → ("x", "y"). Paths with spaces split at " b/".
    static func gitPaths(_ line: String) -> (String?, String?) {
        let rest = line.dropFirst("diff --git ".count)
        if rest.hasPrefix("\"") { return (nil, nil) }
        guard let r = rest.range(of: " b/", options: .backwards) else { return (nil, nil) }
        let a = rest[..<r.lowerBound]
        return (a.hasPrefix("a/") ? String(a.dropFirst(2)) : String(a), String(rest[r.upperBound...]))
    }

    private static func header(_ line: String, into f: inout DiffFile) {
        func after(_ p: String) -> String? { line.hasPrefix(p) ? String(line.dropFirst(p.count)).trimmingCharacters(in: .whitespaces) : nil }
        if let m = after("new file mode ") { f.status = .added; f.newMode = m }
        else if let m = after("deleted file mode ") { f.status = .removed; f.oldMode = m }
        else if let m = after("old mode ") { f.oldMode = m }
        else if let m = after("new mode ") { f.newMode = m }
        else if let p = after("rename from ") { f.status = .renamed; f.oldPath = p }
        else if let p = after("rename to ") { f.status = .renamed; f.path = p }
        else if let p = after("copy from ") { f.status = .copied; f.oldPath = p }
        else if let p = after("copy to ") { f.status = .copied; f.path = p }
        else if let s = after("similarity index ") { f.similarity = Int(s.trimmingCharacters(in: CharacterSet(charactersIn: "%"))) }
        else if let i = after("index ") {
            // `index abc..def 100644`: the mode both sides share.
            let parts = i.split(separator: " ")
            if parts.count > 1 {
                if f.oldMode == nil, f.status != .added { f.oldMode = String(parts[1]) }
                if f.newMode == nil, f.status != .removed { f.newMode = String(parts[1]) }
            }
        }
        else if line.hasPrefix("Binary files ") || line == "GIT binary patch" { f.isBinary = true }
        else if line == "--- /dev/null" { f.status = .added; f.oldPath = nil }
        else if line == "+++ /dev/null" {
            f.status = .removed
        }
        else if let p = after("+++ b/"), f.status != .removed { f.path = p }
        else if let p = after("--- a/"), f.status == .removed || f.path.isEmpty { f.path = p }
    }
}

// MARK: - Line totals (REV-09)

public struct DiffTotals: Equatable, Sendable {
    public var files = 0
    public var additions = 0
    public var deletions = 0
    public init(files: Int = 0, additions: Int = 0, deletions: Int = 0) { self.files = files; self.additions = additions; self.deletions = deletions }
}

/// The header's line totals: implementation files only by default; the marker beside them
/// opens the full count when it differs (tests, docs, generated files and the like excluded).
public struct DiffSummary: Equatable, Sendable {
    public var all: DiffTotals
    public var implementation: DiffTotals

    public init(files: [DiffFile], attributes: GitAttributes) {
        var all = DiffTotals(), impl = DiffTotals()
        for f in files {
            let (a, d) = (f.additions, f.deletions)
            all.files += 1; all.additions += a; all.deletions += d
            if attributes.categories(for: f.path).isImplementation {
                impl.files += 1; impl.additions += a; impl.deletions += d
            }
        }
        self.all = all
        self.implementation = impl
    }

    /// Whether the marker shows: the implementation-only line counts differ from all of them.
    public var showsMarker: Bool { all.additions != implementation.additions || all.deletions != implementation.deletions }

    /// The marker's tooltip.
    public var fullCountText: String {
        "All changes: \(all.files) \(all.files == 1 ? "file" : "files"), +\(all.additions) −\(all.deletions). Tests, docs, generated files and assets are left out of the count beside it."
    }
}

// MARK: - Split view (REV-17)

public struct DiffSplitRow: Equatable, Sendable, Identifiable {
    public var id: Int
    public var left: DiffLineItem?
    public var right: DiffLineItem?

    public enum Half: Sendable, Equatable { case left, right }

    /// The line a half shows. An unchanged line fills both halves; it is one line, commented on
    /// once, on its new side.
    public func line(_ half: Half) -> DiffLineItem? { half == .left ? left : right }

    /// Whether `half` is the one an unchanged line's threads, comment box and scroll target
    /// belong to: the right. Each half of a changed row has its own.
    public func owns(_ half: Half) -> Bool {
        guard let l = line(half) else { return false }
        if half == .left, let r = right, r.id == l.id { return false }
        return true
    }

    /// The lines whose review threads (and comment box) go under this row, left first: a
    /// removed line's LEFT-side threads and an added line's RIGHT-side ones.
    public var threadLines: [(half: Half, line: DiffLineItem)] {
        [Half.left, .right].compactMap { h in owns(h) ? line(h).map { (h, $0) } : nil }
    }

    /// The scroll id of a half: `line:<path>:<line id>` on every half that owns its line (so a
    /// jump to an added line lands on the right), and a placeholder elsewhere.
    public func scrollId(_ half: Half, path: String) -> String {
        if owns(half), let l = line(half) { return "line:\(path):\(l.id)" }
        return "split-\(half == .left ? "l" : "r")-\(path)-\(id)"
    }
}

public enum DiffLayout: String, CaseIterable, Sendable {
    case unified, split

    public var title: String { self == .unified ? "Unified" : "Split" }
    /// The narrowest diff area split view fits in; narrower windows show unified.
    public static let splitMinWidth: Double = 960

    /// What a diff area `width` points wide shows when I prefer `preferred`.
    public static func effective(_ preferred: DiffLayout, width: Double) -> DiffLayout {
        preferred == .split && width < splitMinWidth ? .unified : preferred
    }

    /// A hunk side by side: unchanged lines on both sides; a run of removed lines next to the
    /// run of added lines that follows it, padded with blanks.
    public static func splitRows(_ hunk: DiffHunk) -> [DiffSplitRow] {
        var rows: [DiffSplitRow] = []
        var removed: [DiffLineItem] = [], added: [DiffLineItem] = []
        func flush() {
            for i in 0..<max(removed.count, added.count) {
                rows.append(DiffSplitRow(id: rows.count, left: i < removed.count ? removed[i] : nil, right: i < added.count ? added[i] : nil))
            }
            removed = []; added = []
        }
        for l in hunk.lines {
            switch l.kind {
            case .removed:
                if !added.isEmpty { flush() }
                removed.append(l)
            case .added: added.append(l)
            case .context:
                flush()
                rows.append(DiffSplitRow(id: rows.count, left: l, right: l))
            }
        }
        flush()
        return rows
    }
}

/// The notices above the diff. What loading said ("too large", or why it failed) and what a
/// layout change said ("needs a wider window") are kept apart, so changing the layout never
/// erases the truncation notice, and a new load never erases a layout notice.
public struct DiffNotices: Equatable, Sendable {
    public static let tooLarge = "This diff is too large to show in full; the rest is on GitHub."
    public static let needsWidth = "Split view needs a wider window."

    public var load: String?
    public var layout: String?

    public init() {}

    public mutating func loaded(truncated: Bool) { load = truncated ? Self.tooLarge : nil }
    public mutating func failed(_ message: String) { load = message }

    /// A layout was picked at diff-area `width`: true when it can be used. Split in a window
    /// narrower than `DiffLayout.splitMinWidth` says so instead.
    public mutating func layoutPicked(_ layout: DiffLayout, width: Double) -> Bool {
        let fits = !(layout == .split && width > 0 && DiffLayout.effective(.split, width: width) == .unified)
        self.layout = fits ? nil : Self.needsWidth
        return fits
    }

    /// The bar's text: both notices, the load's first.
    public var text: String? {
        let parts = [load, layout].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " ")
    }
}

// MARK: - Rich previews (REV-35)

public enum DiffPreviewKind: String, Sendable, Equatable, CaseIterable {
    case image, font, markdown, pdf, audio

    public static func of(_ path: String) -> DiffPreviewKind? {
        let ext = (path.split(separator: ".").last.map { String($0).lowercased() }) ?? ""
        guard path.contains(".") else { return nil }
        switch ext {
        case "png", "jpg", "jpeg", "gif", "webp", "heic", "bmp", "tif", "tiff", "ico": return .image
        case "ttf", "otf", "woff", "woff2": return .font
        case "md", "markdown", "mdx": return .markdown
        case "pdf": return .pdf
        case "mp3", "wav", "m4a", "aac", "aif", "aiff", "flac", "caf": return .audio
        default: return nil
        }
    }

    public var title: String {
        switch self {
        case .image: "Image"
        case .font: "Font"
        case .markdown: "Markdown"
        case .pdf: "PDF"
        case .audio: "Audio"
        }
    }

    /// Markdown shows its text diff as well; the others are binary, so the preview is the diff.
    public var hasTextDiff: Bool { self == .markdown }
}

// MARK: - Keys (REV-17, REV-37)

public enum DiffCommand: String, Equatable, Sendable {
    /// ⌘B or ⌃B: unified ↔ split.
    case toggleLayout
    /// ⌘P: the files of this pull request.
    case goToFile
    /// ⇧⌘E: the functions and types this pull request touches.
    case goToSymbol
    /// ⌥⌘G: the sections of the pull request's Guide (REV-15).
    case goToGuideSection
}

public enum DiffKeys {
    /// The diff command a key press means in the pull request view, if any.
    public static func command(key: String, command: Bool, shift: Bool, option: Bool, control: Bool) -> DiffCommand? {
        let k = key.lowercased()
        if k == "b", !shift, !option, command != control { return .toggleLayout }
        // ⌥G types "©" on US layouts; the key code's letter is what counts.
        if command, option, !control, !shift, k == "g" || k == "©" { return .goToGuideSection }
        guard command, !control, !option else { return nil }
        if k == "p", !shift { return .goToFile }
        if k == "e", shift { return .goToSymbol }
        return nil
    }
}

// MARK: - Symbols (REV-37)

public struct DiffSymbol: Equatable, Sendable, Identifiable {
    public var id: String { "\(path):\(lineId):\(name)" }
    public var name: String
    /// `function`, `type` or `scope` (an enclosing function a hunk header names).
    public var kind: String
    public var path: String
    public var lineId: Int
    /// The line number shown (new side, or old for removed code).
    public var line: Int
}

public enum DiffSymbols {
    static let typeWords: Set<String> = ["class", "struct", "enum", "protocol", "interface", "trait", "impl", "type", "extension", "module", "object", "record", "union"]
    static let funcWords: Set<String> = ["func", "fn", "def", "function", "fun", "sub", "method"]

    /// The functions and types declared on lines this diff shows, then the scopes its hunk
    /// headers name, deduplicated by name and file. Comments are not code: a line comment, a
    /// block comment (followed from line to line, on each side of the diff), a Python docstring
    /// or a Ruby `=begin` block never declares anything.
    public static func symbols(in files: [DiffFile]) -> [DiffSymbol] {
        var out: [DiffSymbol] = []
        var seen = Set<String>()
        for f in files where !f.isBinary {
            let lang = CodeLanguage.of(f.path)
            for h in f.hunks {
                // An open comment on the old side (context and removed lines) and on the new
                // side (context and added lines).
                var oldBlock: String?
                var newBlock: String?
                for l in h.lines {
                    let text: String
                    switch l.kind {
                    case .added: text = code(l.text, lang, block: &newBlock)
                    case .removed: text = code(l.text, lang, block: &oldBlock)
                    case .context:
                        _ = code(l.text, lang, block: &oldBlock)
                        text = code(l.text, lang, block: &newBlock)
                    }
                    guard let (name, kind) = declaration(text) else { continue }
                    if seen.insert("\(f.path)|\(name)").inserted {
                        out.append(DiffSymbol(name: name, kind: kind, path: f.path, lineId: l.id, line: l.newLine ?? l.oldLine ?? 0))
                    }
                }
            }
            for h in f.hunks where !h.section.isEmpty {
                guard let (name, _) = declaration(h.section), let first = h.lines.first else { continue }
                if seen.insert("\(f.path)|\(name)").inserted {
                    out.append(DiffSymbol(name: name, kind: "scope", path: f.path, lineId: first.id, line: first.newLine ?? first.oldLine ?? 0))
                }
            }
        }
        return out
    }

    /// A line's code without its comments. `block` is the delimiter that closes a comment
    /// still open from an earlier line (`*/`, `-->`, `"""`, `'''`, `=end`), or nil.
    static func code(_ line: String, _ lang: CodeLanguage, block: inout String?) -> String {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        if lang == .ruby {
            if block == "=end" {
                if trimmed.hasPrefix("=end") { block = nil }
                return ""
            }
            if trimmed.hasPrefix("=begin") { block = "=end"; return "" }
        }
        // A line inside a `/* … */` block whose opening the hunk doesn't show (` * text`).
        if block == nil, lang.blockComments, trimmed == "*" || trimmed.hasPrefix("* ") || trimmed.hasPrefix("*/") { return "" }
        let c = Array(line)
        var out = ""
        var i = 0
        func starts(_ s: String, at j: Int) -> Bool {
            let p = Array(s)
            return j + p.count <= c.count && Array(c[j..<j + p.count]) == p
        }
        func skip(past end: String, from j: Int) -> Int? {
            var k = j
            while k < c.count {
                if starts(end, at: k) { return k + end.count }
                k += 1
            }
            return nil
        }
        while i < c.count {
            if let open = block {
                guard let j = skip(past: open, from: i) else { return out }
                block = nil; i = j; out += " "; continue
            }
            if lang.lineComment.contains(where: { starts($0, at: i) }) { return out }
            if lang.blockComments, starts("/*", at: i) { block = "*/"; i += 2; continue }
            if lang == .html, starts("<!--", at: i) { block = "-->"; i += 4; continue }
            if lang == .python, let q = ["\"\"\"", "'''"].first(where: { starts($0, at: i) }) { block = q; i += 3; continue }
            out.append(c[i]); i += 1
        }
        return out
    }

    /// `func resume(` → ("resume", "function"); `pub struct Session {` → ("Session", "type").
    static func declaration(_ text: String) -> (String, String)? {
        let words = text.split(whereSeparator: { !($0.isLetter || $0.isNumber || $0 == "_" || $0 == "$") }).map(String.init)
        for (i, w) in words.enumerated() where i + 1 < words.count {
            let next = words[i + 1]
            guard let c = next.first, c.isLetter || c == "_" || c == "$" else { continue }
            if funcWords.contains(w) { return (next, "function") }
            if typeWords.contains(w) {
                // `impl Trait for Type` names the type.
                if w == "impl", i + 3 < words.count, words[i + 2] == "for" { return (words[i + 3], "type") }
                return (next, "type")
            }
            // `const resume = (` / `const resume = async (` in JavaScript and TypeScript.
            if ["const", "let", "var"].contains(w), text.contains("=>") || text.contains("function") { return (next, "function") }
        }
        return nil
    }
}

// MARK: - Fetching

public struct PRCommit: Decodable, Equatable, Sendable, Identifiable {
    public struct Author: Decodable, Equatable, Sendable { public var login: String?; public var name: String? }
    public var id: String { sha }
    public var sha: String
    public var short: String
    public var message: String
    public var body: String?
    public var author: Author
    public var date: String?
    public var parents: [String]
}

/// `GET …/changes`: the diff, the commits, `.gitattributes`.
public struct PRChanges: Decodable, Equatable, Sendable {
    public struct CommitRange: Decodable, Equatable, Sendable { public var from: String; public var to: String; public var base: String }
    public var repo: String
    public var number: Int
    public var baseSha: String
    public var headSha: String
    public var commits: [PRCommit]
    public var range: CommitRange?
    public var diff: String
    public var truncated: Bool
    public var gitattributes: String?

    public static func decode(_ data: Data) throws -> PRChanges {
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(PRChanges.self, from: data)
    }

    /// The commit a file's "after" side is read at, and its "before" side.
    public var afterSha: String { range?.to ?? headSha }
    public var beforeSha: String { range?.base ?? baseSha }
}

/// Which commits the diff shows (REV-20): all, or a run of them picked in the commit menu.
/// Picking commits that aren't next to each other selects everything between them, since a
/// diff covers a continuous run.
public struct CommitSelection: Equatable, Sendable {
    public var picked: Set<String> = []

    public init(picked: Set<String> = []) { self.picked = picked }

    public var isAll: Bool { picked.isEmpty }

    /// The first and last picked commit in pull request order, or nil for all of them.
    public func range(in commits: [PRCommit]) -> (from: String, to: String)? {
        let idx = commits.indices.filter { picked.contains(commits[$0].sha) }
        guard let a = idx.min(), let b = idx.max() else { return nil }
        if a == commits.startIndex, b == commits.index(before: commits.endIndex) { return nil }
        return (commits[a].sha, commits[b].sha)
    }

    /// Every commit the range covers (shown checked in the menu).
    public func covered(in commits: [PRCommit]) -> Set<String> {
        guard let r = range(in: commits), let a = commits.firstIndex(where: { $0.sha == r.from }), let b = commits.firstIndex(where: { $0.sha == r.to }) else { return [] }
        return Set(commits[a...b].map(\.sha))
    }

    /// The menu's title: "All commits", "1 commit" or "3 commits".
    public func title(in commits: [PRCommit]) -> String {
        let n = covered(in: commits).count
        return n == 0 ? "All commits" : n == 1 ? "1 commit" : "\(n) commits"
    }

    public mutating func toggle(_ sha: String, in commits: [PRCommit]) {
        var cur = covered(in: commits)
        if cur.contains(sha) { cur.remove(sha) } else { cur.insert(sha) }
        picked = cur
        if range(in: commits) == nil { picked = [] }
    }
}

public enum PRChangesAPI {
    /// A query string with every value strictly encoded: all but unreserved characters
    /// (`A-Z a-z 0-9 - . _ ~`) become `%XX`. `URLComponents` leaves `+` as it is, and servers
    /// (axum among them) read a bare `+` in a query as a space, so `c++/a+b.png` would be asked
    /// for as `c  /a b.png`.
    public static func query(_ items: [(String, String)]) -> String {
        items.map { "\(encode($0.0))=\(encode($0.1))" }.joined(separator: "&")
    }

    static func encode(_ s: String) -> String {
        var allowed = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~")
        return s.addingPercentEncoding(withAllowedCharacters: allowed) ?? s
    }

    static func changesPath(_ ref: PRRef, range: (from: String, to: String)?) -> String {
        var items: [(String, String)] = []
        if let h = ref.host { items.append(("host", h)) }
        if let r = range { items += [("from", r.from), ("to", r.to)] }
        return ref.path + "/changes" + (items.isEmpty ? "" : "?" + query(items))
    }

    /// The path a preview's bytes are read from.
    public static func blobPath(_ ref: PRRef, path: String, sha: String) -> String {
        ref.path + "/blob?" + query([("path", path), ("ref", sha)] + (ref.host.map { [("host", $0)] } ?? []))
    }

    public static func fetch(_ c: ServerConfig, _ ref: PRRef, range: (from: String, to: String)? = nil, session: URLSession = .shared) async throws -> PRChanges {
        try PRChanges.decode(try await PRActions.send(c, changesPath(ref, range: range), method: "GET", body: nil, session: session))
    }

    /// One file's bytes at `sha`, for a preview.
    public static func blob(_ c: ServerConfig, _ ref: PRRef, path: String, sha: String, session: URLSession = .shared) async throws -> Data {
        try await PRActions.send(c, blobPath(ref, path: path, sha: sha), method: "GET", body: nil, session: session)
    }
}
