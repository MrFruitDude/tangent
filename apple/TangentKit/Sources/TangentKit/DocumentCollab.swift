import Foundation

// Live co-editing, version history, authorship, heading links and print layout for pages
// (DOC-07, 08, 09, 15, 17). The server merges body writes and keeps the revisions
// (server/src/doc_collab.rs); these types keep an open editor in step with it.

/// One open page editor's view of the shared body (DOC-07).
///
/// The editor saves as you type: `outgoing` gives what to send (the text plus the revision it
/// was based on), and `incoming` takes in rows from the server. While this device has a body
/// write waiting for its answer, the replica shows that write (its pending edit lies on top of
/// server rows), so nothing is taken in; the answer, which the server merged with everyone
/// else's typing, is. Typing that was not sent yet is merged into what arrives, so a co-editor's
/// change shows up live without losing a keystroke.
public struct DocumentBodySync: Equatable, Sendable {
    /// The server text this editor last took in or sent.
    public private(set) var baseline: String
    /// The server revision `baseline` builds on.
    public private(set) var baseRevision: Int

    public init(body: String, revision: Int) {
        baseline = body
        baseRevision = revision
    }

    /// What to send for the editor's `text`, or nil when there is nothing new.
    public mutating func outgoing(_ text: String) -> (body: String, baseRevision: Int)? {
        guard text != baseline else { return nil }
        baseline = text
        return (text, baseRevision)
    }

    /// A row arrived (the page's body at `revision`). `pending`: this device still has a body
    /// write in flight. Returns the editor's new text when it must change.
    public mutating func incoming(body: String, revision: Int, pending: Bool, editor: String) -> String? {
        guard !pending, revision >= baseRevision else { return nil }
        if body == baseline {
            baseRevision = revision
            return nil
        }
        let merged = TextMerge.merge3(base: baseline, ours: body, theirs: editor)
        baseline = body
        baseRevision = revision
        return merged == editor ? nil : merged
    }
}

/// Who wrote a revision.
public enum RevisionActorKind: String, Codable, Sendable {
    case person, agent, automation

    public var title: String {
        switch self {
        case .person: "Person"
        case .agent: "Agent"
        case .automation: "Automation"
        }
    }
}

/// One listed version of a page (a burst of one writer's typing), newest first (DOC-08).
public struct DocumentRevision: Codable, Sendable, Identifiable, Equatable {
    public var revision: Int
    public var at: String
    public var actorId: String?
    /// The person's agent that wrote it (`AgentIdentity.swift`).
    public var agentId: String?
    public var actorKind: RevisionActorKind
    public var body: String
    public var restoredFrom: Int?
    public var firstRevision: Int
    public var current: Bool
    public var id: Int { revision }
    public var date: Date { Dates.parse(at) ?? Date() }

    enum CodingKeys: String, CodingKey {
        case revision, at, body, current
        case actorId = "actor_id", agentId = "agent_id", actorKind = "actor_kind", restoredFrom = "restored_from", firstRevision = "first_revision"
    }

    public init(revision: Int, at: String, actorId: String?, agentId: String? = nil, actorKind: RevisionActorKind, body: String, restoredFrom: Int? = nil, firstRevision: Int? = nil, current: Bool = false) {
        self.revision = revision
        self.at = at
        self.actorId = actorId
        self.agentId = agentId
        self.actorKind = actorKind
        self.body = body
        self.restoredFrom = restoredFrom
        self.firstRevision = firstRevision ?? revision
        self.current = current
    }
}

/// A run of the current body written by one writer (DOC-09), in UTF-16 offsets.
public struct AuthorshipSpan: Codable, Sendable, Equatable {
    public var start: Int
    public var length: Int
    public var actorId: String?
    public var agentId: String?
    public var actorKind: RevisionActorKind
    /// One key per writer: a person and each of their agents are apart.
    public var writer: String { agentId ?? actorId ?? "-" }
    public var range: NSRange { NSRange(location: start, length: length) }

    enum CodingKeys: String, CodingKey {
        case start, length
        case actorId = "actor_id", agentId = "agent_id", actorKind = "actor_kind"
    }

    public init(start: Int, length: Int, actorId: String?, agentId: String? = nil, actorKind: RevisionActorKind = .person) {
        self.start = start
        self.length = length
        self.actorId = actorId
        self.agentId = agentId
        self.actorKind = actorKind
    }
}

public struct DocumentAuthorship: Codable, Sendable, Equatable {
    public var revision: Int
    public var spans: [AuthorshipSpan]

    /// Writers in order of how much of the page they wrote.
    /// One entry each: their first span, with the length of all of them.
    public var writers: [AuthorshipSpan] {
        var total: [String: AuthorshipSpan] = [:]
        var order: [String] = []
        for s in spans {
            if total[s.writer] == nil { order.append(s.writer); total[s.writer] = s } else { total[s.writer]!.length += s.length }
        }
        return order.compactMap { total[$0] }.sorted { $0.length > $1.length }
    }
}

extension Workspace {
    /// Whether this device has a body write for the page waiting to be sent or answered.
    public func hasPendingBody(_ id: String) -> Bool {
        store.outbox().contains { $0.entity == Document.entity && $0.id == id && ($0.data["body"] != nil || $0.data["restore_revision"] != nil) }
    }

    /// Saves the editor's text, based on `baseRevision`: the server merges it with whatever
    /// co-editors wrote since (DOC-07).
    public func saveDocumentBody(_ id: String, _ body: String, baseRevision: Int) {
        guard documents[id] != nil, body != documents[id]?.body else { return }
        updateDocument(id, ["body": .string(body), "base_revision": .number(Double(baseRevision))])
    }

    /// Rolls the page's body back to an earlier revision (DOC-08): recorded as a new revision.
    public func restoreDocumentRevision(_ id: String, _ revision: DocumentRevision) {
        guard documents[id] != nil, canEditDocument(id) else { return }
        submit([Mutation(entity: Document.entity, id: id, kind: "update", data: ["restore_revision": .number(Double(revision.revision))])])
        overwriteLocal(entity: Document.entity, id: id, ["body": .string(revision.body)])
    }
}

extension SyncEngine {
    /// A page's versions, newest first (`GET /api/documents/{id}/revisions`).
    public func documentRevisions(_ id: String) async throws -> [DocumentRevision] {
        guard let req = request("/api/documents/\(id)/revisions") else { throw SyncError.badResponse(0) }
        struct List: Decodable { var revisions: [DocumentRevision] }
        return try JSONDecoder().decode(List.self, from: try await send(req)).revisions
    }

    /// Who wrote each part of a page (`GET /api/documents/{id}/authorship`).
    public func documentAuthorship(_ id: String) async throws -> DocumentAuthorship {
        guard let req = request("/api/documents/\(id)/authorship") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(DocumentAuthorship.self, from: try await send(req))
    }
}

// MARK: - Heading links (DOC-15)

/// A section heading of a page and the anchor its link jumps to.
public struct DocumentHeading: Equatable, Sendable, Identifiable {
    public var level: Int
    public var title: String
    public var slug: String
    /// The heading line in the body (UTF-16).
    public var range: NSRange
    public var id: String { slug }
}

public enum DocumentOutline {
    /// The headings of a Markdown body, outside code blocks, each with a unique anchor.
    public static func headings(in markdown: String) -> [DocumentHeading] {
        let ns = markdown as NSString
        var out: [DocumentHeading] = []
        var used: [String: Int] = [:]
        var fenced = false
        var loc = 0
        while loc < ns.length {
            let lineRange = ns.lineRange(for: NSRange(location: loc, length: 0))
            let line = ns.substring(with: lineRange).trimmingCharacters(in: .newlines)
            loc = NSMaxRange(lineRange)
            if line.trimmingCharacters(in: .whitespaces).hasPrefix("```") { fenced.toggle(); continue }
            guard !fenced else { continue }
            let hashes = line.prefix { $0 == "#" }.count
            guard (1...6).contains(hashes), line.dropFirst(hashes).first == " " else { continue }
            let title = line.dropFirst(hashes).trimmingCharacters(in: .whitespaces).trimmingCharacters(in: CharacterSet(charactersIn: "#")).trimmingCharacters(in: .whitespaces)
            guard !title.isEmpty else { continue }
            var slug = slugify(title)
            if slug.isEmpty { slug = "section" }
            if let n = used[slug] { used[slug] = n + 1; slug += "-\(n + 1)" } else { used[slug] = 1 }
            out.append(DocumentHeading(level: hashes, title: title, slug: slug, range: NSRange(location: lineRange.location, length: (line as NSString).length)))
        }
        return out
    }

    /// Lower-case letters and digits, words joined by hyphens: `Release & rollback` → `release-rollback`.
    public static func slugify(_ title: String) -> String {
        var words: [String] = []
        var current = ""
        for ch in title.lowercased() {
            if ch.isLetter || ch.isNumber { current.append(ch) } else if !current.isEmpty { words.append(current); current = "" }
        }
        if !current.isEmpty { words.append(current) }
        return words.joined(separator: "-")
    }

    /// A link that opens the page at one heading: `tangent://document/<id>#<anchor>`.
    public static func link(document id: String, heading: DocumentHeading) -> String {
        Workspace.documentLink(id) + "#" + heading.slug
    }

    /// The heading a link's anchor names, in this body.
    public static func heading(_ anchor: String, in markdown: String) -> DocumentHeading? {
        let a = anchor.removingPercentEncoding ?? anchor
        return headings(in: markdown).first { $0.slug == a } ?? headings(in: markdown).first { $0.slug == slugify(a) }
    }
}

// MARK: - Print layout (DOC-17)

/// A page laid out for print: blocks, wide tables split into parts that fit the paper, and
/// comments as numbered endnotes (inline ones marked where their quote is).
public struct PrintableDocument: Equatable, Sendable {
    public enum Block: Equatable, Sendable {
        case heading(level: Int, text: String)
        case paragraph(String)
        case bullet(String, depth: Int)
        case code(String)
        case quote(String)
        case rule
        /// A table, or one part of a table too wide for the page (its first column repeated).
        case table(header: [String], rows: [[String]], part: Int, parts: Int)
    }

    public struct Endnote: Equatable, Sendable {
        public var number: Int
        public var quote: String?
        public var author: String
        public var date: Date
        public var body: String
        public var replies: [(author: String, body: String)]
        public var resolved: Bool

        public static func == (a: Endnote, b: Endnote) -> Bool {
            a.number == b.number && a.quote == b.quote && a.author == b.author && a.body == b.body && a.resolved == b.resolved
                && a.replies.map(\.author) == b.replies.map(\.author) && a.replies.map(\.body) == b.replies.map(\.body)
        }
    }

    public var title: String
    public var byline: String
    public var blocks: [Block]
    public var endnotes: [Endnote]

    /// Columns a printed table holds before it is split.
    public static let maxColumns = 5

    /// Superscript digits for endnote markers.
    public static func marker(_ n: Int) -> String {
        let sup: [Character] = ["⁰", "¹", "²", "³", "⁴", "⁵", "⁶", "⁷", "⁸", "⁹"]
        return String(String(n).compactMap { $0.wholeNumberValue.map { sup[$0] } })
    }

    /// Lays out `markdown`. `notes` are the page's threads, inline ones with their place in the
    /// body; markers go after each inline quote, numbered in reading order.
    public static func layout(title: String, byline: String = "", markdown: String, notes: [(range: NSRange?, endnote: Endnote)], maxColumns: Int = maxColumns) -> PrintableDocument {
        // Number inline threads by where their quote is, then the others by date.
        let ordered = notes.filter { $0.range != nil }.sorted { $0.range!.location < $1.range!.location }
            + notes.filter { $0.range == nil }.sorted { $0.endnote.date < $1.endnote.date }
        var endnotes: [Endnote] = []
        var marks: [(Int, String)] = []
        for (i, n) in ordered.enumerated() {
            var e = n.endnote
            e.number = i + 1
            endnotes.append(e)
            if let r = n.range { marks.append((NSMaxRange(r), marker(i + 1))) }
        }
        let text = NSMutableString(string: markdown)
        for (at, mark) in marks.sorted(by: { $0.0 > $1.0 }) where at <= text.length { text.insert(mark, at: at) }
        return PrintableDocument(title: title, byline: byline, blocks: blocks(text as String, maxColumns: maxColumns), endnotes: endnotes)
    }

    static func blocks(_ markdown: String, maxColumns: Int) -> [Block] {
        var out: [Block] = []
        let lines = markdown.components(separatedBy: "\n")
        var i = 0
        var paragraph: [String] = []
        func flush() {
            let p = paragraph.joined(separator: " ").trimmingCharacters(in: .whitespaces)
            if !p.isEmpty { out.append(.paragraph(p)) }
            paragraph = []
        }
        func cells(_ line: String) -> [String] {
            var t = line.trimmingCharacters(in: .whitespaces)
            if t.hasPrefix("|") { t.removeFirst() }
            if t.hasSuffix("|") { t.removeLast() }
            return t.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        }
        func isSeparator(_ line: String) -> Bool {
            let c = cells(line)
            return !c.isEmpty && c.allSatisfy { !$0.isEmpty && $0.allSatisfy { "-:".contains($0) } }
        }
        while i < lines.count {
            let line = lines[i]
            let t = line.trimmingCharacters(in: .whitespaces)
            if t.hasPrefix("```") {
                flush()
                var code: [String] = []
                i += 1
                while i < lines.count, !lines[i].trimmingCharacters(in: .whitespaces).hasPrefix("```") { code.append(lines[i]); i += 1 }
                out.append(.code(code.joined(separator: "\n")))
                i += 1
                continue
            }
            if t.hasPrefix("|"), i + 1 < lines.count, isSeparator(lines[i + 1]) {
                flush()
                let header = cells(line)
                var rows: [[String]] = []
                i += 2
                while i < lines.count, lines[i].trimmingCharacters(in: .whitespaces).hasPrefix("|") {
                    var r = cells(lines[i])
                    if r.count < header.count { r += Array(repeating: "", count: header.count - r.count) }
                    rows.append(Array(r.prefix(header.count)))
                    i += 1
                }
                out += splitTable(header: header, rows: rows, maxColumns: maxColumns)
                continue
            }
            let hashes = t.prefix { $0 == "#" }.count
            if (1...6).contains(hashes), t.dropFirst(hashes).first == " " {
                flush()
                out.append(.heading(level: hashes, text: t.dropFirst(hashes).trimmingCharacters(in: .whitespaces)))
            } else if t == "---" || t == "***" || t == "___" {
                flush()
                out.append(.rule)
            } else if t.hasPrefix("> ") || t == ">" {
                flush()
                out.append(.quote(String(t.dropFirst()).trimmingCharacters(in: .whitespaces)))
            } else if let m = t.range(of: #"^([-*+]|\d+[.)])( \[[ xX]\])? "#, options: .regularExpression) {
                flush()
                let indent = line.prefix { $0 == " " || $0 == "\t" }.count
                let mark = t[m].trimmingCharacters(in: .whitespaces)
                let glyph = mark.hasPrefix("-") || mark.hasPrefix("*") || mark.hasPrefix("+")
                    ? (mark.contains("[x]") || mark.contains("[X]") ? "☑︎" : mark.contains("[ ]") ? "☐" : "•") : mark
                out.append(.bullet(glyph + " " + t[m.upperBound...], depth: indent / 2))
            } else if t.isEmpty {
                flush()
            } else {
                paragraph.append(t)
            }
            i += 1
        }
        flush()
        return out
    }

    /// A table with more than `maxColumns` columns becomes parts that each repeat the first column.
    static func splitTable(header: [String], rows: [[String]], maxColumns: Int) -> [Block] {
        guard header.count > maxColumns, maxColumns >= 2 else { return [.table(header: header, rows: rows, part: 1, parts: 1)] }
        let rest = Array(1..<header.count)
        let per = maxColumns - 1
        let chunks = stride(from: 0, to: rest.count, by: per).map { Array(rest[$0..<min($0 + per, rest.count)]) }
        return chunks.enumerated().map { n, cols in
            let pick = [0] + cols
            return .table(header: pick.map { header[$0] }, rows: rows.map { r in pick.map { $0 < r.count ? r[$0] : "" } }, part: n + 1, parts: chunks.count)
        }
    }
}

extension Workspace {
    /// The page laid out for print: its threads (resolved ones too) become endnotes (DOC-17).
    public func printable(document id: String) -> PrintableDocument? {
        guard let d = documents[id] else { return nil }
        let name = { (uid: String?, agent: String?) in self.author(uid, agent: agent)?.signature ?? "Someone" }
        let notes: [(range: NSRange?, endnote: PrintableDocument.Endnote)] = documentThreads(id, includeResolved: true).map { c in
            let range = c.isInline ? InlineAnchor.locate(quote: c.anchorQuote ?? "", offset: c.anchorOffset ?? 0, in: d.body) : nil
            let replies = self.replies(to: c.id).map { (author: name($0.userId, $0.agentId), body: $0.body) }
            return (range, .init(number: 0, quote: c.anchorQuote, author: name(c.userId, c.agentId), date: c.createdAt, body: c.body, replies: replies, resolved: c.isResolved))
        }
        let formatter = DateFormatter()
        formatter.dateStyle = .medium
        let byline = "\(name(d.creatorId, d.agentId)) · updated \(formatter.string(from: d.updatedAt))"
        return PrintableDocument.layout(title: d.title, byline: byline, markdown: d.body, notes: notes)
    }
}
