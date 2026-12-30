import Foundation
import Observation

/// Running issue searches over the replica (`Search.swift` has the query rules and the index),
/// looking issues up by identifier, and this device's recent searches and viewed issues.
extension Workspace {
    /// At most this many results, as in the reference.
    public static let searchCap = 500

    /// Full-text issue search: identifier (exact key or loose "tng12"), title, description,
    /// comments and label names. `filter` narrows matches before the cap; with no words but a
    /// filter, every issue the filter matches is listed.
    public func searchIssues(_ text: String, filter: ViewFilter? = nil, sort: SearchSort = .relevance,
                             limit: Int = Workspace.searchCap) -> SearchResults {
        let query = SearchQuery(text)
        let live = filter.flatMap { $0.isEmpty ? nil : $0 }
        guard !query.isEmpty || live != nil else { return .empty }
        searchIndex.refresh(self)
        let index = searchIndex
        // Titles and labels answer at once; what is in descriptions and comments joins when the
        // server's answer arrives (`textRevision`).
        let remote = query.isEmpty ? nil : matches(TextQuery(query))
        var tiers: [String: SearchHit.Tier] = [:]

        if query.isEmpty {
            for id in issues.keys { tiers[id] = .content }
        } else {
            if let exact = issue(forKey: text) { tiers[exact.id] = .identifier }
            // Every term and phrase must match somewhere in the issue.
            var candidates: Set<String>?
            var termWords: [Set<String>] = []
            for (n, term) in query.terms.enumerated() {
                let words = index.words(matching: term)
                termWords.append(words)
                var found = index.issues(with: words)
                if let remote { found.formUnion(remote.issues.filter { $0.value.terms.contains(n) }.keys) }
                candidates = candidates.map { $0.intersection(found) } ?? found
            }
            for (n, phrase) in query.phrases.enumerated() {
                var found: Set<String>?
                for w in phrase { let p = index.issues(withWord: w); found = found.map { $0.intersection(p) } ?? p }
                let needle = " " + phrase.joined(separator: " ") + " "
                var verified = (found ?? []).filter { id in
                    guard let d = index.docs[id] else { return false }
                    return d.titleNorm.contains(needle) || d.bodyNorm.contains(needle) || d.commentsNorm.contains(needle) || d.labelsNorm.contains(needle)
                }
                if let remote { verified.formUnion(remote.issues.filter { $0.value.phrases.contains(n) }.keys) }
                candidates = candidates.map { $0.intersection(verified) } ?? Set(verified)
            }
            for id in candidates ?? [] where tiers[id] == nil {
                guard let d = index.docs[id] else { continue }
                var inTitle = 0
                for words in termWords where !d.title.isDisjoint(with: words) { inTitle += 1 }
                for phrase in query.phrases where d.titleNorm.contains(" " + phrase.joined(separator: " ") + " ") { inTitle += 1 }
                let parts = query.terms.count + query.phrases.count
                tiers[id] = inTitle == parts ? .title : inTitle > 0 ? .partTitle : .content
            }
            // "tng-1" or "tng1" also lists TNG-10, TNG-11… after the exact issue.
            let compact = Self.compactKey(text)
            if compact.contains(where: \.isNumber), compact.first?.isLetter == true {
                for issue in issues.values where tiers[issue.id] == nil && Self.compactKey(identifier(issue)).hasPrefix(compact) {
                    tiers[issue.id] = .content
                }
            }
            // Letters in order ("bdv" → "Board view"), only when nothing else matched.
            if tiers.isEmpty, query.phrases.isEmpty, query.terms.count == 1, let term = query.terms.first, term.count >= 2 {
                for issue in issues.values where Fuzzy.matches(term, SearchText.fold(issue.title)) { tiers[issue.id] = .fuzzy }
            }
        }

        // Sort keys computed once per match: (rank, time, id).
        var matched: [(rank: Int, time: Double, tier: SearchHit.Tier, issue: Issue)] = []
        matched.reserveCapacity(tiers.count)
        for (id, tier) in tiers {
            guard let issue = issues[id] else { continue }
            if let live, !live.matches(issue, in: self) { continue }
            switch sort {
            case .relevance: matched.append((tier.rawValue * 8 + stateBucket(issue), -issue.updatedAt.timeIntervalSinceReferenceDate, tier, issue))
            case .updated: matched.append((0, -issue.updatedAt.timeIntervalSinceReferenceDate, tier, issue))
            case .created: matched.append((0, -issue.createdAt.timeIntervalSinceReferenceDate, tier, issue))
            }
        }
        matched.sort { a, b in
            if a.rank != b.rank { return a.rank < b.rank }
            if a.time != b.time { return a.time < b.time }
            return a.issue.id < b.issue.id
        }
        let hits = matched.prefix(min(limit, Self.searchCap)).map { _, _, tier, issue in
            let ranges = tier == .identifier ? [] : Self.highlights(in: issue.title, query: query, index: index)
            let snippet = tier == .content && !query.isEmpty && ranges.isEmpty ? self.snippet(issue, query, index, remote?.issues[issue.id]) : nil
            return SearchHit(issue: issue, tier: tier, titleRanges: ranges, snippet: snippet)
        }
        return SearchResults(hits: Array(hits), total: matched.count)
    }

    /// Started work first, then unstarted (and triage), backlog, completed, canceled, archived.
    public func stateBucket(_ issue: Issue) -> Int {
        if issue.archivedAt != nil { return 5 }
        switch states[issue.stateId]?.type {
        case .started: return 0
        case .unstarted, .triage: return 1
        case .backlog: return 2
        case .completed: return 3
        case .canceled: return 4
        case nil: return 2
        }
    }

    /// The issue a key names: "TNG-12", "tng12", "Tng 12", or a team's previous key.
    public func issue(forKey text: String) -> Issue? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let digits = t.lastIndex(where: { !$0.isNumber }).map({ t.index(after: $0) }), digits < t.endIndex,
              let number = Int(t[digits...]) else { return nil }
        var key = String(t[..<digits])
        if key.hasSuffix("-") || key.hasSuffix(" ") { key.removeLast() }
        guard !key.isEmpty, key.allSatisfy({ $0.isLetter || $0.isNumber }) else { return nil }
        if let team = team(forKey: key), let hit = issues.values.first(where: { $0.teamId == team.id && $0.number == number }) { return hit }
        // An issue that moved to another team still answers to its old identifier.
        let old = "\(key.uppercased())-\(number)"
        let keys = Set([key.uppercased()] + (team(forKey: key).map { [$0.key] + $0.previousKeys } ?? []))
        return issues.values.first { i in i.previousIdentifiers.contains { p in
            p == old || keys.contains(String(p.split(separator: "-").first ?? "")) && p.hasSuffix("-\(number)")
        } }
    }

    /// Quick issue switcher: recently viewed issues first when nothing is typed, else matches
    /// on the identifier or on title words (also partial words), best first.
    public func switcherIssues(_ text: String, limit: Int = 50) -> [Issue] {
        let q = SearchQuery(text)
        if q.isEmpty, issue(forKey: text) == nil { return recentIssues(limit: limit) }
        let recent = Dictionary(recents.issueIds.enumerated().map { ($1, $0) }, uniquingKeysWith: { a, _ in a })
        var scored: [(Int, Int, Int, Issue)] = []
        let exact = issue(forKey: text)
        let compact = Self.compactKey(text)
        for issue in issues.values {
            var tier: Int?
            if issue.id == exact?.id { tier = 0 }
            else {
                let words = SearchText.words(issue.title).map(\.word)
                let norm = " " + words.joined(separator: " ") + " "
                let all = q.terms.allSatisfy { t in words.contains { searchIndex.matches($0, t) } }
                    && q.phrases.allSatisfy { norm.contains(" " + $0.joined(separator: " ") + " ") }
                if all, !q.isEmpty { tier = words.first.map { w in q.terms.first.map { w.hasPrefix($0) } ?? false } == true ? 1 : 2 }
                else if compact.contains(where: \.isNumber), Self.compactKey(identifier(issue)).hasPrefix(compact) { tier = 3 }
            }
            if let tier { scored.append((tier, recent[issue.id] ?? Int.max, stateBucket(issue), issue)) }
        }
        return scored.sorted { a, b in
            (a.0, a.1, a.2) != (b.0, b.1, b.2) ? (a.0, a.1, a.2) < (b.0, b.1, b.2) : a.3.updatedAt > b.3.updatedAt
        }.prefix(limit).map(\.3)
    }

    /// Recently viewed issues that still exist, newest first.
    public func recentIssues(limit: Int = 20) -> [Issue] {
        recents.issueIds.compactMap { issues[$0] }.prefix(limit).map { $0 }
    }

    // MARK: Helpers

    static func compactKey(_ s: String) -> String { String(s.lowercased().filter { $0.isLetter || $0.isNumber }) }

    /// Where the query's words and phrases appear in `title`.
    static func highlights(in title: String, query: SearchQuery, index: SearchIndex) -> [NSRange] {
        let words = SearchText.words(title)
        var ranges: [NSRange] = []
        for w in words {
            for term in query.terms {
                if w.word.hasPrefix(term) {
                    // Only the typed part of a longer word, when folding kept its length.
                    let len = w.word.utf16.count == w.range.length ? min(term.utf16.count, w.range.length) : w.range.length
                    ranges.append(NSRange(location: w.range.location, length: len))
                    break
                }
                if index.stem(w.word) == index.stem(term) { ranges.append(w.range); break }
            }
        }
        for phrase in query.phrases where !phrase.isEmpty && words.count >= phrase.count {
            for i in 0...(words.count - phrase.count) where (0..<phrase.count).allSatisfy({ words[i + $0].word == phrase[$0] }) {
                let a = words[i].range, b = words[i + phrase.count - 1].range
                ranges.append(NSRange(location: a.location, length: b.location + b.length - a.location))
            }
        }
        return merge(ranges)
    }

    static func merge(_ ranges: [NSRange]) -> [NSRange] {
        var out: [NSRange] = []
        for r in ranges.sorted(by: { $0.location < $1.location }) {
            if let last = out.last, r.location <= last.location + last.length {
                out[out.count - 1].length = max(last.location + last.length, r.location + r.length) - last.location
            } else {
                out.append(r)
            }
        }
        return out
    }

    /// The first line of description, else comment, where the query matches.
    private func snippet(_ issue: Issue, _ query: SearchQuery, _ index: SearchIndex, _ found: TextMatches.Match?) -> SearchHit.Snippet? {
        let sources: [(SearchHit.Snippet.Source, String)] = [(.description, issue.description), (.comment, index.docs[issue.id]?.commentText ?? ""),
                                                             (.caption, index.docs[issue.id]?.captionText ?? ""),
                                                             (found?.source ?? .description, found?.text ?? "")]
        for (source, text) in sources where !text.isEmpty {
            for line in text.split(whereSeparator: \.isNewline) {
                let s = String(line)
                let ranges = Self.highlights(in: s, query: query, index: index)
                guard let first = ranges.first else { continue }
                // Keep about 24 characters before the first match.
                let ns = s as NSString
                var start = max(0, first.location - 24)
                if start > 0 { let space = ns.range(of: " ", options: [], range: NSRange(location: start, length: first.location - start)); if space.location != NSNotFound { start = space.location + 1 } }
                let cut = ns.substring(from: start)
                let prefix = start > 0 ? "…" : ""
                let shift = (prefix as NSString).length - start
                return SearchHit.Snippet(source: source, text: prefix + cut,
                                         ranges: ranges.map { NSRange(location: $0.location + shift, length: $0.length) }.filter { $0.location >= 0 })
            }
        }
        return nil
    }
}

/// Text the server is asked to find in descriptions, comments, captions and pages: words and
/// phrases by the rules of `SearchQuery`, or one literal string.
struct TextQuery: Hashable, Sendable {
    var terms: [String] = []
    var phrases: [[String]] = []
    var contains: String?

    init(_ q: SearchQuery) { terms = q.terms; phrases = q.phrases }
    init(containing text: String) { contains = text }
}

/// The issues and pages it found.
struct TextMatches: Sendable {
    struct Match: Sendable {
        /// Which terms and phrases of the query the text has, by position.
        var terms: Set<Int> = [], phrases: Set<Int> = []
        var source: SearchHit.Snippet.Source = .description
        var text = ""
    }
    var issues: [String: Match] = [:]
    var documents: [String: Match] = [:]
    var at = Date()
}

extension Workspace {
    /// What the server found for this query; asks when it hasn't yet, or a while ago. Nil when
    /// nothing was asked: everything is here, or the answer isn't back.
    func matches(_ query: TextQuery) -> TextMatches? {
        guard store.lean else { return nil }
        _ = textRevision
        let known = textMatches[query]
        if known.map({ -$0.at.timeIntervalSinceNow > 30 }) ?? true { onNeedText?(query) }
        return known
    }

    func takeMatches(_ found: TextMatches, for query: TextQuery) {
        guard store.lean else { return }
        textMatches[query] = found
        if textMatches.count > 6, let oldest = textMatches.min(by: { $0.value.at < $1.value.at })?.key { textMatches[oldest] = nil }
        textRevision &+= 1
    }

    /// Whether the server is still looking for this text in descriptions and comments.
    public func isSearching(_ text: String) -> Bool {
        let q = SearchQuery(text)
        return !q.isEmpty && store.lean && matches(TextQuery(q)) == nil
    }

    /// Issues whose description or comments have exactly this text. With lean sync the answer
    /// comes from the server and is empty until then.
    public func issues(containing text: String) -> [Issue] {
        guard store.lean else {
            let commented = Set(comments.values.filter { $0.body.contains(text) }.compactMap(\.issueId))
            return issues.values.filter { $0.description.contains(text) || commented.contains($0.id) }
        }
        return (matches(TextQuery(containing: text))?.issues.keys).map { $0.compactMap { issues[$0] } } ?? []
    }
}

/// This device's recent searches and recently viewed issues. Private to the device: kept in
/// the local replica's metadata, never synced.
@MainActor
@Observable
public final class SearchRecents {
    public private(set) var searches: [String] = []
    public private(set) var issueIds: [String] = []
    /// Everything I opened, newest first: the clock button's "Recently viewed".
    public private(set) var places: [RecentPlace] = []
    @ObservationIgnored private let store: LocalStore
    public static let maxSearches = 8
    public static let maxIssues = 20
    /// More than the list shows, so a deleted or hidden one doesn't leave it short.
    public static let maxPlaces = 40

    init(store: LocalStore) {
        self.store = store
        searches = Self.load(store, "recent_searches")
        issueIds = Self.load(store, "recent_issues")
        places = Self.load(store, "recent_places").compactMap(RecentPlace.init(text:))
        // A device that only kept issues until now starts with those.
        if places.isEmpty { places = issueIds.map { RecentPlace(.issue, $0) } }
    }

    public func recordSearch(_ text: String) {
        let q = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return }
        searches.removeAll { $0.caseInsensitiveCompare(q) == .orderedSame }
        searches.insert(q, at: 0)
        if searches.count > Self.maxSearches { searches.removeLast(searches.count - Self.maxSearches) }
        save("recent_searches", searches)
    }

    public func record(_ place: RecentPlace) {
        guard places.first != place else { return }
        places.removeAll { $0 == place }
        places.insert(place, at: 0)
        if places.count > Self.maxPlaces { places.removeLast(places.count - Self.maxPlaces) }
        save("recent_places", places.map(\.text))
    }

    public func recordView(_ issueId: String) {
        record(RecentPlace(.issue, issueId))
        guard issueIds.first != issueId else { return }
        issueIds.removeAll { $0 == issueId }
        issueIds.insert(issueId, at: 0)
        if issueIds.count > Self.maxIssues { issueIds.removeLast(issueIds.count - Self.maxIssues) }
        save("recent_issues", issueIds)
    }

    public func removeSearch(_ text: String) {
        searches.removeAll { $0 == text }
        save("recent_searches", searches)
    }

    public func clear() {
        searches = []; issueIds = []; places = []
        save("recent_searches", []); save("recent_issues", []); save("recent_places", [])
    }

    private func save(_ key: String, _ list: [String]) {
        store.setMeta(key, String(decoding: (try? JSONEncoder().encode(list)) ?? Data("[]".utf8), as: UTF8.self))
    }

    private static func load(_ store: LocalStore, _ key: String) -> [String] {
        guard let s = store.meta(key) else { return [] }
        return (try? JSONDecoder().decode([String].self, from: Data(s.utf8))) ?? []
    }
}
