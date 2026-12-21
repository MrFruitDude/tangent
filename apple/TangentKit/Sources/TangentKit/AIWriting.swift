import Foundation

// The agent as a writer (wave 32 `ai-writing`, server/src/ai_writing/): drafts of project updates
// (PROJ-59), agent edits to pages marked in the margin (DOC-10), page import from other tools
// (DOC-16) and AI-written release notes (RLS-13). The server makes every model call; the kit
// decodes the answers and keeps the logic the apps share.

/// Why a writing call failed, in the server's words.
public struct AIWritingError: Error, LocalizedError, Equatable {
    public var status: Int
    public var message: String
    public var errorDescription: String? { message }
    public init(status: Int, message: String) { self.status = status; self.message = message }
}

extension SyncEngine {
    /// Sends a JSON body and decodes a 2xx answer, or throws the server's message.
    func writingCall<T: Decodable>(_ path: String, method: String = "POST", body: [String: Any]? = nil, as: T.Type) async throws -> T {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: data) else { throw AIWritingError(status: 0, message: "Not connected to a server.") }
        let (out, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else { throw AIWritingError(status: status, message: AIWriting.message(out) ?? "The server answered \(status).") }
        return try JSONDecoder().decode(T.self, from: out)
    }
}

public enum AIWriting {
    /// `{"error": {"message": …}}` or `{"error": "…"}`.
    public static func message(_ data: Data) -> String? {
        guard let o = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        if let e = o["error"] as? [String: Any], let m = e["message"] as? String { return m }
        return o["error"] as? String ?? o["message"] as? String
    }
}

// MARK: - PROJ-59: agent-drafted project updates

public struct UpdateDraft: Decodable, Sendable, Equatable {
    public struct Sources: Decodable, Sendable, Equatable {
        public var changes: Int
        public var issues: Int
        public var messages: Int
        public var channels: [String]
        public var problems: [String]
    }
    public var body: String
    public var health: ProjectHealth?
    public var model: String
    public var since: String
    public var sources: Sources

    enum CodingKeys: String, CodingKey { case body, health, model, since, sources }
    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        body = try c.decode(String.self, forKey: .body)
        health = (try? c.decodeIfPresent(String.self, forKey: .health)).flatMap { $0.flatMap(ProjectHealth.init(rawValue:)) }
        model = try c.decode(String.self, forKey: .model)
        since = try c.decode(String.self, forKey: .since)
        sources = try c.decode(Sources.self, forKey: .sources)
    }

    /// What the agent read, for the line under the draft ("Drafted from 3 issues, 2 project
    /// changes and 4 messages in #launch since Dec 9").
    public var sourceLine: String {
        var parts: [String] = []
        func n(_ k: Int, _ one: String, _ many: String) -> String { "\(k) \(k == 1 ? one : many)" }
        if sources.issues > 0 { parts.append(n(sources.issues, "issue", "issues")) }
        if sources.changes > 0 { parts.append(n(sources.changes, "project change", "project changes")) }
        if sources.messages > 0 { parts.append(n(sources.messages, "message", "messages") + (sources.channels.isEmpty ? "" : " in " + sources.channels.joined(separator: ", "))) }
        let what = parts.isEmpty ? "the project's progress" : Self.list(parts)
        let date = Dates.parse(since).map { $0.formatted(.dateTime.month(.abbreviated).day()) } ?? "the last update"
        return "Drafted from \(what) since \(date)"
    }

    static func list(_ parts: [String]) -> String {
        switch parts.count {
        case 0: ""
        case 1: parts[0]
        default: parts.dropLast().joined(separator: ", ") + " and " + parts.last!
        }
    }
}

extension SyncEngine {
    /// Asks the agent for a draft; with `draft`, revises it as `instruction` says.
    public func draftProjectUpdate(_ projectId: String, instruction: String? = nil, draft: String? = nil) async throws -> UpdateDraft {
        var body: [String: Any] = [:]
        if let i = instruction?.trimmingCharacters(in: .whitespacesAndNewlines), !i.isEmpty { body["instruction"] = i }
        if let d = draft?.trimmingCharacters(in: .whitespacesAndNewlines), !d.isEmpty { body["draft"] = d }
        return try await writingCall("/api/projects/\(projectId)/update-draft", body: body, as: UpdateDraft.self)
    }
}

// MARK: - DOC-10: agent edits to pages

public struct AgentEdit: Decodable, Sendable, Equatable, Identifiable {
    public struct Range: Decodable, Sendable, Equatable { public var start: Int; public var length: Int }
    public enum Status: String, Decodable, Sendable { case pending, accepted, rejected }
    public var id: String
    public var documentId: String
    public var requestedBy: String?
    public var instruction: String
    public var revision: Int
    public var status: Status
    public var added: Int
    public var removed: Int
    public var ranges: [Range]
    public var selection: Range?

    enum CodingKeys: String, CodingKey {
        case id, instruction, revision, status, added, removed, ranges, selection
        case documentId = "document_id", requestedBy = "requested_by"
    }

    public var nsRanges: [NSRange] { ranges.map { NSRange(location: $0.start, length: $0.length) } }
}

/// Where an editor marks an agent's edits: the lines its text is on.
public enum AgentEditMarks {
    /// The line ranges (UTF-16, without their line break) that hold any of `ranges` in `text`,
    /// merged and in order. A deletion-only edit has no ranges and marks nothing.
    public static func lines(_ text: String, _ ranges: [NSRange]) -> [NSRange] {
        let ns = text as NSString
        var out: [NSRange] = []
        for r in ranges where r.length > 0 && NSMaxRange(r) <= ns.length {
            var at = r.location
            while at < NSMaxRange(r) {
                let line = ns.lineRange(for: NSRange(location: at, length: 0))
                var content = line
                while content.length > 0, [10, 13].contains(ns.character(at: NSMaxRange(content) - 1)) { content.length -= 1 }
                if content.length == 0 && line.length > 0 { content = NSRange(location: line.location, length: 0) }
                // A range that only covers line breaks belongs to the line it ends.
                if !out.contains(where: { $0.location == content.location }) { out.append(content) }
                at = max(NSMaxRange(line), at + 1)
            }
        }
        return out.sorted { $0.location < $1.location }
    }

    /// The edits' marks for `text`, by edit: what the margin draws.
    public static func marks(_ text: String, _ edits: [AgentEdit]) -> [(edit: AgentEdit, lines: [NSRange])] {
        edits.filter { $0.status == .pending }.map { ($0, lines(text, $0.nsRanges)) }
    }

    /// The banner line for a page's pending edits.
    public static func banner(_ edits: [AgentEdit]) -> String {
        let pending = edits.filter { $0.status == .pending }
        switch pending.count {
        case 0: return ""
        case 1: return "The agent edited this page: “\(pending[0].instruction)”"
        default: return "The agent made \(pending.count) edits to this page"
        }
    }
}

extension SyncEngine {
    /// Asks the agent to revise the page, or the passage `selection` (UTF-16, as editors index).
    public func agentEditDocument(_ id: String, instruction: String, selection: NSRange? = nil, baseRevision: Int? = nil) async throws -> AgentEdit {
        var body: [String: Any] = ["instruction": instruction]
        if let s = selection, s.length > 0 { body["selection"] = ["start": s.location, "length": s.length] }
        if let baseRevision { body["base_revision"] = baseRevision }
        struct Out: Decodable { var edit: AgentEdit }
        return try await writingCall("/api/documents/\(id)/agent-edit", body: body, as: Out.self).edit
    }

    /// A page's pending agent edits, with what each wrote.
    public func agentEdits(_ id: String) async throws -> [AgentEdit] {
        struct Out: Decodable { var edits: [AgentEdit] }
        return try await writingCall("/api/documents/\(id)/agent-edits", method: "GET", as: Out.self).edits
    }

    /// Keep (accept) or take out (reject) an agent edit.
    public func decideAgentEdit(_ documentId: String, _ editId: String, accept: Bool) async throws -> AgentEdit {
        struct Out: Decodable { var edit: AgentEdit }
        return try await writingCall("/api/documents/\(documentId)/agent-edits/\(editId)/\(accept ? "accept" : "reject")", as: Out.self).edit
    }
}

// MARK: - DOC-16: page import

public enum DocumentImportSource: String, CaseIterable, Sendable, Identifiable {
    case notion, confluence, googleDocs = "google_docs"
    public var id: String { rawValue }
    public var title: String {
        switch self {
        case .notion: "Notion"
        case .confluence: "Confluence"
        case .googleDocs: "Google Docs"
        }
    }
    /// How to get the export each tool makes.
    public var hint: String {
        switch self {
        case .notion: "In Notion, open ••• › Export, choose Markdown & CSV and Include subpages, then pick the .zip here."
        case .confluence: "In Confluence, open Space settings › Export space, choose HTML, then pick the .zip here."
        case .googleDocs: "Download a doc as Web page (.html, zipped) or Markdown, or download a Drive folder, then pick the file here."
        }
    }
}

/// Where imported top pages go.
public enum DocumentImportDestination: Equatable, Sendable {
    case personal, workspace, team(String), project(String), page(String)
    var json: Any {
        switch self {
        case .personal: "personal"
        case .workspace: "workspace"
        case .team(let id): ["kind": "team", "id": id]
        case .project(let id): ["kind": "project", "id": id]
        case .page(let id): ["kind": "page", "id": id]
        }
    }
}

public struct DocumentImportReport: Decodable, Sendable, Equatable {
    public struct Page: Decodable, Sendable, Equatable { public var id: String; public var title: String; public var parentId: String?
        enum CodingKeys: String, CodingKey { case id, title, parentId = "parent_id" } }
    public struct Item: Decodable, Sendable, Equatable, Hashable { public var page: String?; public var what: String
        public var line: String { page.map { "\($0): \(what)" } ?? what } }
    public var source: String
    public var pages: [Page]
    public var files: Int
    public var notTransferred: [Item]
    public var movedUp: [Item]
    public var skipped: [Item]
    enum CodingKeys: String, CodingKey { case source, pages, files, notTransferred = "not_transferred", movedUp = "moved_up", skipped }

    /// The report's headline.
    public var summary: String {
        let p = pages.count == 1 ? "1 page" : "\(pages.count) pages"
        let f = files == 0 ? "" : files == 1 ? " and 1 file" : " and \(files) files"
        let src = DocumentImportSource(rawValue: source)?.title ?? source
        return "Imported \(p)\(f) from \(src)"
    }
    /// Everything that didn't come across, for the "What didn't transfer" list.
    public var gaps: [Item] { notTransferred + movedUp + skipped }
    /// The imported top pages (those whose parent isn't another imported page).
    public var topPages: [Page] { let ids = Set(pages.map(\.id)); return pages.filter { $0.parentId.map { !ids.contains($0) } ?? true } }
}

extension SyncEngine {
    /// Imports an export file (a .zip, or one .md or .html file).
    public func importDocuments(_ data: Data, filename: String, source: DocumentImportSource?, destination: DocumentImportDestination) async throws -> DocumentImportReport {
        let body: [String: Any] = ["filename": filename, "data": data.base64EncodedString(), "source": source?.rawValue ?? "auto", "destination": destination.json]
        return try await writingCall("/api/documents/import", body: body, as: DocumentImportReport.self)
    }
}

// MARK: - RLS-13: AI release notes

/// The agent's mark on a release note (`release_notes.ai`), until a person edits it.
public struct ReleaseNoteAI: Sendable, Hashable {
    public var model: String
    public var by: String?
    public var at: Date?
    public init?(_ json: JSON?) {
        guard let o = json?.object, let m = o["model"]?.string else { return nil }
        model = m
        by = o["by"]?.string
        at = Dates.parse(o["at"]?.string)
    }
}

public enum ReleaseNotesTemplate {
    /// What the server uses when a pipeline has no template.
    public static let fallback = "## Highlights\nOne or two sentences on what matters most to people using the product.\n\n## New\n- One line per new capability.\n\n## Improved\n- One line per improvement.\n\n## Fixed\n- One line per fix."
    public static let maxLength = 4_000

    /// The fields a template change sends: trimmed, empty clears it.
    public static func fields(_ text: String) -> Row? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard t.count <= maxLength else { return nil }
        return ["notes_template": t.isEmpty ? .null : .string(t)]
    }
}

extension Workspace {
    public func setPipelineNotesTemplate(_ id: String, _ text: String) {
        guard let f = ReleaseNotesTemplate.fields(text), releasePipelines[id]?.notesTemplate != f["notes_template"]?.string else { return }
        updatePipeline(id, f)
    }

    public func setPipelineAINotes(_ id: String, _ on: Bool) {
        guard releasePipelines[id]?.aiNotes != on else { return }
        updatePipeline(id, ["ai_notes": .bool(on)])
    }

    /// A continuous pipeline's releases between two (ends included), in completion order: what
    /// "Generate notes for a range" covers.
    public func releaseRange(_ pipelineId: String, from: String, to: String) -> [Release] {
        let list = releases.values.filter { $0.pipelineId == pipelineId }.sorted { ($0.completedAt ?? .distantFuture, $0.createdAt, $0.id) < ($1.completedAt ?? .distantFuture, $1.createdAt, $1.id) }
        guard let a = list.firstIndex(where: { $0.id == from }), let z = list.firstIndex(where: { $0.id == to }) else { return [] }
        return Array(list[min(a, z)...max(a, z)])
    }
}

extension SyncEngine {
    /// Has the agent write the note for one release.
    public func generateReleaseNotes(release: String) async throws -> ReleaseNote? {
        try await generateReleaseNotes(body: ["release_id": release])
    }

    /// Has the agent write the note for a continuous pipeline's range of releases.
    public func generateReleaseNotes(pipeline: String, from: String, to: String) async throws -> ReleaseNote? {
        try await generateReleaseNotes(body: ["pipeline_id": pipeline, "from_release_id": from, "to_release_id": to])
    }

    private func generateReleaseNotes(body: [String: Any]) async throws -> ReleaseNote? {
        struct Out: Decodable { var note: Row }
        let out = try await writingCall("/api/releases/notes/generate", body: body, as: Out.self)
        return ReleaseNote(row: out.note)
    }
}
