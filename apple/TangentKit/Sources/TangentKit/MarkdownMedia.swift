import Foundation

/// Images (and video or audio files) written as `![name](url)` in Markdown, outside code. An
/// embed on a line of its own is drawn below that line; one inside a paragraph (an importer
/// rewrites inline images to `![alt](/api/files/<id>)` mid-sentence) is drawn below its
/// paragraph, instead of staying raw Markdown text.
public enum MarkdownMedia {
    public struct Match: Equatable, Sendable {
        /// The whole `![name](url)`.
        public var range: NSRange
        public var name: String
        public var url: String
        /// Alone on its line (spaces after it allowed).
        public var ownLine: Bool
        /// The line holding it, without the line break: the space for the media goes below it.
        public var line: NSRange
    }

    private static let regex = try! NSRegularExpression(pattern: #"!\[([^\]\n]*)\]\(([^)\s]+)\)"#)

    public static func find(in text: String) -> [Match] {
        let ns = text as NSString
        let code = codeRanges(ns)
        return regex.matches(in: text, range: NSRange(location: 0, length: ns.length)).compactMap { m in
            guard !code.contains(where: { NSIntersectionRange($0, m.range).length > 0 }) else { return nil }
            var start = 0, end = 0, contentsEnd = 0
            ns.getLineStart(&start, end: &end, contentsEnd: &contentsEnd, for: m.range)
            let line = NSRange(location: start, length: contentsEnd - start)
            let after = ns.substring(with: NSRange(location: NSMaxRange(m.range), length: max(0, contentsEnd - NSMaxRange(m.range))))
            let ownLine = m.range.location == start && after.allSatisfy { $0 == " " || $0 == "\t" }
            return Match(range: m.range, name: ns.substring(with: m.range(at: 1)), url: ns.substring(with: m.range(at: 2)), ownLine: ownLine, line: line)
        }
    }

    /// Fenced code blocks and inline code spans, where `![…](…)` is just text.
    static func codeRanges(_ ns: NSString) -> [NSRange] {
        var out: [NSRange] = []
        var fenceStart: Int?
        var location = 0
        while location < ns.length {
            let line = ns.lineRange(for: NSRange(location: location, length: 0))
            let text = ns.substring(with: line).trimmingCharacters(in: .whitespaces)
            if text.hasPrefix("```") || text.hasPrefix("~~~") {
                if let s = fenceStart { out.append(NSRange(location: s, length: NSMaxRange(line) - s)); fenceStart = nil } else { fenceStart = line.location }
            } else if fenceStart == nil {
                // Inline code: pairs of backticks within the line.
                var open: Int?
                for i in line.location..<NSMaxRange(line) where ns.character(at: i) == 0x60 {
                    if let o = open { out.append(NSRange(location: o, length: i - o + 1)); open = nil } else { open = i }
                }
            }
            location = NSMaxRange(line)
        }
        if let s = fenceStart { out.append(NSRange(location: s, length: ns.length - s)) }
        return out
    }
}
