import Foundation

/// Issue search: what a query means, how words are compared, and the index it runs on.
/// `Workspace+Search.swift` runs queries; this file has no Workspace state of its own.

/// How search results are ordered.
public enum SearchSort: String, CaseIterable, Codable, Sendable {
    /// Best match: identifier, then title, then descriptions and comments, each favouring
    /// work in progress over unstarted, backlog, closed and archived issues.
    case relevance, updated, created

    public var title: String {
        switch self {
        case .relevance: "Best match"
        case .updated: "Last updated"
        case .created: "Newest"
        }
    }
}

/// A parsed search query.
public struct SearchQuery: Equatable, Sendable {
    /// The text as typed.
    public var raw: String
    /// Unquoted words, folded to lower case, with English filler words dropped. Each matches
    /// words that start with it or share its stem ("crash" finds "crashes", "crashing").
    public var terms: [String]
    /// Quoted phrases, as folded words. Each matches only those exact words, in that order.
    public var phrases: [[String]]

    public var isEmpty: Bool { terms.isEmpty && phrases.isEmpty }

    public init(_ raw: String) {
        self.raw = raw
        var unquoted: [String] = []
        var phrases: [[String]] = []
        var outside = "", inside = "", quoted = false
        for ch in raw {
            if ch == "\"" || ch == "\u{201C}" || ch == "\u{201D}" {
                if quoted {
                    let words = SearchText.words(inside).map(\.word)
                    if !words.isEmpty { phrases.append(words) }
                    inside = ""
                }
                quoted.toggle()
                outside.append(" ")
            } else if quoted {
                inside.append(ch)
            } else {
                outside.append(ch)
            }
        }
        // An unclosed quote still means "exactly these words".
        if quoted { let words = SearchText.words(inside).map(\.word); if !words.isEmpty { phrases.append(words) } }
        unquoted = SearchText.words(outside).map(\.word)
        let kept = unquoted.filter { !StopWords.english.contains($0) }
        // A query of nothing but filler words still searches for them.
        self.terms = kept.isEmpty && phrases.isEmpty ? unquoted : kept
        self.phrases = phrases
    }
}

/// Common English filler words, ignored in unquoted queries.
public enum StopWords {
    public static let english: Set<String> = [
        "a", "an", "the", "and", "or", "but", "nor", "of", "to", "in", "on", "at", "by", "for", "with", "from", "into",
        "onto", "about", "as", "is", "are", "was", "were", "be", "been", "being", "am", "it", "its", "this", "that",
        "these", "those", "there", "then", "than", "so", "if", "do", "does", "did", "has", "have", "had", "not", "no",
        "i", "me", "my", "we", "our", "you", "your", "he", "she", "him", "her", "they", "them", "their", "what", "which",
        "who", "whom", "when", "where", "why", "how", "all", "any", "can", "will", "would", "should", "could", "just",
        "very", "too", "also", "up", "out", "over", "under", "again", "via", "per",
    ]
}

/// A light English stemmer: enough that plurals and -ing/-ed forms find each other.
public enum Stemmer {
    public static func stem(_ word: String) -> String {
        guard word.count > 3, word.unicodeScalars.allSatisfy({ $0.isASCII }) else { return word }
        var w = Array(word.utf8)
        func ends(_ s: String) -> Bool { let u = Array(s.utf8); return w.count > u.count && Array(w.suffix(u.count)) == u }
        func drop(_ n: Int) { w.removeLast(n) }
        let vowels = Set("aeiouy".utf8)
        func undouble() {
            // "running" → "runn" → "run", but "falling" keeps "fall".
            if w.count >= 3, w[w.count - 1] == w[w.count - 2], !vowels.contains(w[w.count - 1]), !Set("lsz".utf8).contains(w[w.count - 1]) { drop(1) }
        }
        if ends("sses") { drop(2) }
        else if ends("ies") && w.count > 4 { drop(3); w.append(UInt8(ascii: "y")) }
        else if ends("ches") || ends("shes") || ends("xes") || ends("zes") || ends("sses") { drop(2) }
        else if ends("s") && !ends("ss") && !ends("us") && !ends("is") { drop(1) }
        if ends("ing") && w.count >= 6 { drop(3); undouble() }
        else if ends("ed") && !ends("eed") && w.count >= 5 { drop(2); undouble() }
        else if ends("ly") && w.count >= 6 { drop(2) }
        // "cache" / "caching" / "cached" all end up as "cach".
        if ends("e") && w.count >= 5 { drop(1) }
        if w.last == UInt8(ascii: "y"), w.count > 4 { w[w.count - 1] = UInt8(ascii: "i") }
        return String(decoding: w, as: UTF8.self)
    }
}

/// Splitting text into folded words, with where each word sits (UTF-16 offsets, for highlighting).
public enum SearchText {
    public struct Word: Equatable, Sendable {
        public var word: String
        public var range: NSRange
    }

    /// Lower case, accents removed.
    public static func fold(_ s: String) -> String {
        s.unicodeScalars.allSatisfy(\.isASCII) ? s.lowercased() : s.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil)
    }

    /// Letters and digits make words; everything else separates them.
    public static func words(_ text: String) -> [Word] {
        if let ascii = asciiWords(text) { return ascii }
        var out: [Word] = []
        var current = String.UnicodeScalarView()
        var start = 0, offset = 0
        func flush() {
            if !current.isEmpty { out.append(Word(word: fold(String(current)), range: NSRange(location: start, length: offset - start))) }
            current = String.UnicodeScalarView()
        }
        for scalar in text.unicodeScalars {
            if scalar.properties.isAlphabetic || scalar.properties.numericType != nil {
                if current.isEmpty { start = offset }
                current.append(scalar)
            } else {
                flush()
            }
            offset += scalar.utf16.count
        }
        flush()
        return out
    }

    /// The fast path for plain ASCII text (most titles and descriptions): bytes are UTF-16 offsets.
    private static func asciiWords(_ text: String) -> [Word]? {
        var out: [Word] = []
        var buf: [UInt8] = []
        buf.reserveCapacity(32)
        var start = 0
        var ok = true
        let ran: Void? = text.utf8.withContiguousStorageIfAvailable { bytes in
            for i in 0..<bytes.count {
                let b = bytes[i]
                if b >= 0x80 { ok = false; return }
                let lower = b >= 65 && b <= 90 ? b + 32 : b
                if (lower >= 97 && lower <= 122) || (b >= 48 && b <= 57) {
                    if buf.isEmpty { start = i }
                    buf.append(lower)
                } else if !buf.isEmpty {
                    out.append(Word(word: String(decoding: buf, as: UTF8.self), range: NSRange(location: start, length: buf.count)))
                    buf.removeAll(keepingCapacity: true)
                }
            }
            if !buf.isEmpty { out.append(Word(word: String(decoding: buf, as: UTF8.self), range: NSRange(location: start, length: buf.count))) }
        }
        return ok && ran != nil ? out : nil
    }

    /// The words of `text` joined by single spaces, with a space at each end, so a phrase is
    /// found with `contains(" " + phrase + " ")`.
    static func normalized(_ words: [Word]) -> String { " " + words.map(\.word).joined(separator: " ") + " " }

    /// The text of an "@…" filter being typed at the end of `query`: "@ma" gives "ma",
    /// "@assignee:ma" gives "assignee:ma". Nil when the last word does not start with "@".
    public static func mention(in query: String) -> String? {
        guard let at = query.lastIndex(of: "@") else { return nil }
        if at > query.startIndex, !query[query.index(before: at)].isWhitespace { return nil }
        let rest = query[query.index(after: at)...]
        return rest.contains(where: \.isWhitespace) ? nil : String(rest)
    }

    /// The query without the "@…" being typed: the text that is searched for.
    public static func withoutMention(_ query: String) -> String {
        guard mention(in: query) != nil, let at = query.lastIndex(of: "@") else { return query }
        return String(query[..<at]).trimmingCharacters(in: .whitespaces)
    }
}

/// One search result.
public struct SearchHit: Equatable, Sendable {
    public enum Tier: Int, Comparable, Sendable {
        /// The query is this issue's identifier ("TNG-12", "tng12").
        case identifier
        /// Every query word or phrase is in the title.
        case title
        /// Some are in the title, the rest in the description, comments or labels.
        case partTitle
        /// Only in the description, comments, labels, or the start of the identifier.
        case content
        /// Letters of the title in order (only when nothing else matched).
        case fuzzy
        public static func < (a: Tier, b: Tier) -> Bool { a.rawValue < b.rawValue }
    }

    /// A line of description or comment around a match, for results whose title doesn't show why.
    public struct Snippet: Equatable, Sendable {
        public enum Source: String, Sendable { case description, comment, caption }
        public var source: Source
        public var text: String
        public var ranges: [NSRange]
    }

    public var issue: Issue
    public var tier: Tier
    /// Where the query's words appear in the title (UTF-16 ranges).
    public var titleRanges: [NSRange]
    public var snippet: Snippet?

    public static func == (a: SearchHit, b: SearchHit) -> Bool {
        a.issue.id == b.issue.id && a.tier == b.tier && a.titleRanges == b.titleRanges && a.snippet == b.snippet
    }
}

public struct SearchResults: Sendable {
    public var hits: [SearchHit]
    /// Matches before the cap.
    public var total: Int
    public var capped: Bool { total > hits.count }
    public static let empty = SearchResults(hits: [], total: 0)
}

/// Words of every issue's title and labels, kept up to date as they change: only issues whose
/// text changed are indexed again. Descriptions, comments and captions are indexed too when they
/// are all here; with lean sync the server searches those (`TextMatches`).
@MainActor
final class SearchIndex {
    struct Doc {
        var fingerprint: Int
        var title: Set<String>
        var other: Set<String>     // description, comments and label names
        var titleNorm: String
        var bodyNorm: String
        var commentsNorm: String
        var labelsNorm: String
        var commentText: String
        /// What is said in the issue's videos (EDIT-26).
        var captionText: String = ""
    }

    private(set) var docs: [String: Doc] = [:]
    /// Word → issues that have it anywhere.
    private var postings: [String: Set<String>] = [:]
    /// Stem → words with that stem.
    private var byStem: [String: Set<String>] = [:]
    private var stems: [String: String] = [:]
    private var revision = -1
    private var titlesOnly = false

    /// Forgets everything; the next search builds it again.
    func clear() { docs = [:]; postings = [:]; byStem = [:]; stems = [:]; revision = -1 }

    func stem(_ word: String) -> String {
        if let s = stems[word] { return s }
        let s = Stemmer.stem(word)
        stems[word] = s
        return s
    }

    func refresh(_ ws: Workspace) {
        guard ws.revision != revision else { return }
        revision = ws.revision
        let titlesOnly = ws.isLean
        if titlesOnly != self.titlesOnly { clear(); self.titlesOnly = titlesOnly; revision = ws.revision }
        var commentsByIssue: [String: [Comment]] = [:]
        if !titlesOnly { for c in ws.comments.values { if let id = c.issueId { commentsByIssue[id, default: []].append(c) } } }
        var captionsByIssue: [String: [MediaCaption]] = [:]
        if !titlesOnly { for c in ws.mediaCaptions.values { captionsByIssue[c.issueId, default: []].append(c) } }
        for id in docs.keys where ws.issues[id] == nil { remove(id) }
        for issue in ws.issues.values {
            let comments = commentsByIssue[issue.id] ?? []
            let description = titlesOnly ? "" : issue.description
            let labelNames = issue.labelIds.compactMap { ws.labels[$0]?.name }
            var h = Hasher()
            h.combine(issue.title); h.combine(description); h.combine(labelNames)
            var commentHash = 0
            for c in comments { var ch = Hasher(); ch.combine(c.id); ch.combine(c.body); commentHash ^= ch.finalize() }
            h.combine(commentHash)
            let captionText = (captionsByIssue[issue.id] ?? []).sorted { $0.id < $1.id }.map(\.text).joined(separator: "\n")
            h.combine(captionText)
            let fp = h.finalize()
            if docs[issue.id]?.fingerprint == fp { continue }
            remove(issue.id)
            let ordered = comments.sorted { $0.createdAt < $1.createdAt }.map(\.body).joined(separator: "\n")
            let t = SearchText.words(issue.title), b = SearchText.words(description)
            let c = SearchText.words(ordered), l = SearchText.words(labelNames.joined(separator: " "))
            let v = SearchText.words(captionText)
            let doc = Doc(fingerprint: fp, title: Set(t.map(\.word)), other: Set((b + c + l + v).map(\.word)),
                          titleNorm: SearchText.normalized(t), bodyNorm: SearchText.normalized(b),
                          commentsNorm: SearchText.normalized(c + v), labelsNorm: SearchText.normalized(l), commentText: ordered,
                          captionText: captionText)
            docs[issue.id] = doc
            for w in doc.title.union(doc.other) {
                postings[w, default: []].insert(issue.id)
                byStem[stem(w), default: []].insert(w)
            }
        }
    }

    private func remove(_ id: String) {
        guard let old = docs.removeValue(forKey: id) else { return }
        for w in old.title.union(old.other) {
            postings[w]?.remove(id)
            if postings[w]?.isEmpty == true {
                postings[w] = nil
                byStem[stem(w)]?.remove(w)
            }
        }
    }

    /// Words in the index that a query term matches: same start, or same stem.
    func words(matching term: String) -> Set<String> {
        var out = byStem[stem(term)] ?? []
        for w in postings.keys where w.hasPrefix(term) { out.insert(w) }
        return out
    }

    func issues(with words: Set<String>) -> Set<String> {
        var out = Set<String>()
        for w in words { if let p = postings[w] { out.formUnion(p) } }
        return out
    }

    func issues(withWord w: String) -> Set<String> { postings[w] ?? [] }

    /// True when `word` (from a title or text) matches query `term`.
    func matches(_ word: String, _ term: String) -> Bool { word.hasPrefix(term) || stem(word) == stem(term) }
}
