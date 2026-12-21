import Foundation

// Guided reviews and agent coding-session review (wave 31 `agent-review`, server
// `agent_review.rs`): the Guide tab's model and display options (REV-15, REV-16), the commit
// signing key and the workspace rule (REV-27), the live diff of a coding run (REV-36) and the
// "Resolve conflicts" draft (REV-38).

// MARK: - Workspace settings

/// `GET/PUT /api/code-review/settings`.
public struct CodeReviewSettings: Decodable, Equatable, Sendable {
    public var guidesEnabled: Bool
    /// The model guides use; nil: the workspace's coding model (Settings › AI).
    public var guideModel: String?
    public var requireSignedCommits: Bool

    public init(guidesEnabled: Bool = true, guideModel: String? = nil, requireSignedCommits: Bool = false) {
        self.guidesEnabled = guidesEnabled; self.guideModel = guideModel; self.requireSignedCommits = requireSignedCommits
    }

    public static func decode(_ data: Data) throws -> CodeReviewSettings {
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(CodeReviewSettings.self, from: data)
    }
}

/// One change to the workspace settings (admins).
public struct CodeReviewSettingsChange: Sendable, Equatable {
    public var guidesEnabled: Bool?
    /// `.some(nil)`: back to the workspace's coding model.
    public var guideModel: String??
    public var requireSignedCommits: Bool?

    public init(guidesEnabled: Bool? = nil, guideModel: String?? = nil, requireSignedCommits: Bool? = nil) {
        self.guidesEnabled = guidesEnabled; self.guideModel = guideModel; self.requireSignedCommits = requireSignedCommits
    }

    /// From automation's `key=value` words (`true`, `false`, `null`).
    public init?(words: [(String, String)]) {
        for (k, v) in words {
            switch (k, v) {
            case ("guides_enabled", "true"), ("guides_enabled", "false"): guidesEnabled = v == "true"
            case ("require_signed_commits", "true"), ("require_signed_commits", "false"): requireSignedCommits = v == "true"
            case ("guide_model", _): guideModel = .some(v == "null" ? nil : v)
            default: return nil
            }
        }
    }

    public var body: [String: Any] {
        var b: [String: Any] = [:]
        if let g = guidesEnabled { b["guides_enabled"] = g }
        if let r = requireSignedCommits { b["require_signed_commits"] = r }
        if let m = guideModel { b["guide_model"] = m.map { $0 as Any } ?? NSNull() }
        return b
    }
}

// MARK: - Guides (REV-15)

/// `GET …/guide`: the pull request split into explained sections, core changes first.
public struct PRGuide: Decodable, Equatable, Sendable {
    public struct Section: Decodable, Equatable, Sendable, Identifiable {
        public var id: String
        public var title: String
        /// `core` or `supporting`.
        public var kind: String
        public var explanation: String
        public var files: [String]
        public var isCore: Bool { kind == "core" }
        public init(id: String, title: String, kind: String, explanation: String, files: [String]) {
            self.id = id; self.title = title; self.kind = kind; self.explanation = explanation; self.files = files
        }
    }
    public struct File: Decodable, Equatable, Sendable {
        public var path: String
        public var category: String
        public var additions: Int
        public var deletions: Int
    }

    public var enabled: Bool
    public var repo: String?
    public var number: Int?
    public var headSha: String?
    public var model: String?
    public var generatedAt: String?
    public var sections: [Section]
    public var files: [File]
    public var reviewed: [String]

    public init(enabled: Bool, sections: [Section] = [], files: [File] = [], reviewed: [String] = [], model: String? = nil) {
        self.enabled = enabled; self.sections = sections; self.files = files; self.reviewed = reviewed; self.model = model
    }

    enum CodingKeys: String, CodingKey { case enabled, repo, number, headSha, model, generatedAt, sections, files, reviewed }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        enabled = try c.decode(Bool.self, forKey: .enabled)
        repo = try c.decodeIfPresent(String.self, forKey: .repo)
        number = try c.decodeIfPresent(Int.self, forKey: .number)
        headSha = try c.decodeIfPresent(String.self, forKey: .headSha)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        generatedAt = try c.decodeIfPresent(String.self, forKey: .generatedAt)
        sections = try c.decodeIfPresent([Section].self, forKey: .sections) ?? []
        files = try c.decodeIfPresent([File].self, forKey: .files) ?? []
        reviewed = try c.decodeIfPresent([String].self, forKey: .reviewed) ?? []
    }

    public static func decode(_ data: Data) throws -> PRGuide {
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(PRGuide.self, from: data)
    }

    /// "Core change" or "Supporting change", for a section's badge.
    public static func kindTitle(_ s: Section) -> String { s.isCore ? "Core change" : "Supporting change" }
}

/// How the Guide shows test files when expanded (REV-16 "Test files").
public enum GuideTestFiles: String, CaseIterable, Sendable {
    case preview, source
    public var title: String { self == .preview ? "Preview" : "Source" }
}

/// The Guide tab's Display options (REV-16).
public struct GuideDisplay: Equatable, Sendable {
    /// Test diffs start collapsed until expanded.
    public var minimizeTests = true
    public var testFiles: GuideTestFiles = .preview
    public var hideGenerated = false
    public var hideReviewed = false
    public init() {}
}

/// One file in a guide section, as the Guide draws it.
public struct GuideRow: Equatable, Sendable, Identifiable {
    public var id: String { path }
    public var path: String
    public var category: FileCategory
    public var reviewed: Bool
    /// Drawn as its header only.
    public var collapsed: Bool
    /// A test file shown as the list of its test cases instead of its code.
    public var testPreview: Bool
}

public struct GuideSectionLayout: Equatable, Sendable, Identifiable {
    public var id: String { section.id }
    public var section: PRGuide.Section
    public var rows: [GuideRow]
    /// Files of the section the display options hide.
    public var hidden: Int
}

public enum GuideLayout {
    /// The sections with their files after the display options. `expanded` holds files I opened
    /// (a minimized test, a reviewed file); `collapsed` files I closed.
    public static func sections(_ guide: PRGuide, attributes: GitAttributes, display: GuideDisplay, reviewed: Set<String>, expanded: Set<String> = [], collapsed: Set<String> = []) -> [GuideSectionLayout] {
        guide.sections.map { s in
            var rows: [GuideRow] = []
            var hidden = 0
            for path in s.files {
                let cat = attributes.categories(for: path).primary
                let isReviewed = reviewed.contains(path)
                if (display.hideGenerated && cat == .generated) || (display.hideReviewed && isReviewed) {
                    hidden += 1
                    continue
                }
                let folded: Bool
                if collapsed.contains(path) { folded = true }
                else if expanded.contains(path) { folded = false }
                else { folded = (cat == .test && display.minimizeTests) || isReviewed }
                rows.append(GuideRow(path: path, category: cat, reviewed: isReviewed, collapsed: folded, testPreview: cat == .test && display.testFiles == .preview))
            }
            return GuideSectionLayout(section: s, rows: rows, hidden: hidden)
        }
    }

    /// "2 files hidden by display options", or nil.
    public static func hiddenText(_ layout: [GuideSectionLayout]) -> String? {
        let n = layout.reduce(0) { $0 + $1.hidden }
        return n == 0 ? nil : "\(n) \(n == 1 ? "file" : "files") hidden by display options"
    }

    /// "3 of 7 files reviewed".
    public static func progress(_ guide: PRGuide, reviewed: Set<String>) -> String {
        let all = Set(guide.sections.flatMap(\.files))
        return "\(all.intersection(reviewed).count) of \(all.count) files reviewed"
    }
}

/// The test cases a test file's diff adds or keeps (REV-16 "Test files: Preview").
public enum TestPreview {
    static let patterns: [NSRegularExpression] = [
        #"^\s*(?:pub\s+)?(?:async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*\("#,            // Rust (after #[test])
        #"^\s*@Test(?:\("([^"]+)"\))?\s*(?:func\s+([A-Za-z_][A-Za-z0-9_]*))?"#,       // Swift Testing
        #"^\s*func\s+(test[A-Za-z0-9_]*)\s*\("#,                                       // XCTest
        #"^\s*(?:it|test)\s*\(\s*['"`]([^'"`]+)['"`]"#,                                // JS / TS
        #"^\s*def\s+(test_[A-Za-z0-9_]*)\s*\("#,                                       // Python
        #"^\s*func\s+(Test[A-Za-z0-9_]*)\s*\("#,                                       // Go
    ].compactMap { try? NSRegularExpression(pattern: $0) }

    /// Names of the tests in the file's new side, in order; for Rust only functions marked as tests.
    public static func cases(in file: DiffFile) -> [String] {
        var out: [String] = []
        var rustTestNext = false
        for line in file.hunks.flatMap(\.lines) where line.kind != .removed {
            let t = line.text
            let trimmed = t.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("#[test]") || trimmed.hasPrefix("#[tokio::test") { rustTestNext = true; continue }
            let range = NSRange(t.startIndex..., in: t)
            for (i, re) in patterns.enumerated() {
                guard let m = re.firstMatch(in: t, range: range) else { continue }
                if i == 0 && !rustTestNext { break }
                let name = (1..<m.numberOfRanges).lazy.compactMap { Range(m.range(at: $0), in: t).map { String(t[$0]) } }.first
                if let name, !out.contains(name) { out.append(name) }
                break
            }
            if !trimmed.isEmpty && !trimmed.hasPrefix("#[") { rustTestNext = false }
        }
        return out
    }
}

// MARK: - Commit signing (REV-27)

/// My commit signing key (`/api/account/signing-key`).
public struct SigningKey: Decodable, Equatable, Sendable {
    public var publicKey: String
    public var fingerprint: String
    public var createdAt: String?
}

public enum SigningKeyText {
    /// What to do with the public key.
    public static let instructions = "Add this public key to your GitHub account as a signing key (Settings › SSH and GPG keys › New SSH key, key type Signing Key). GitHub checks this key and the commit identity to verify signatures."
    public static let none = "No key yet. Generate one so coding sessions can sign the commits they make for you."
    public static func delegation(fingerprint: String?, required: Bool) -> String {
        if let fingerprint, !fingerprint.isEmpty {
            let short = fingerprint.count > 20 ? String(fingerprint.prefix(18)) + "…" : fingerprint
            return "Sign with your key · \(short)"
        }
        return required ? "Add a signing key to start coding." : "Commits will be unsigned."
    }

    public static func required(_ on: Bool) -> String? {
        on ? "Your workspace requires a signing key for coding sessions that make commits." : nil
    }
}

// MARK: - Live agent diff (REV-36)

/// `GET /api/agent-sessions/{id}/diff`.
public struct AgentLiveDiff: Decodable, Equatable, Sendable {
    public struct Commit: Decodable, Equatable, Sendable {
        public var sha: String
        public var short: String
        public var message: String
        public var signed: Bool
        public var verified: Bool
    }
    public struct Signing: Decodable, Equatable, Sendable {
        public var required: Bool
        public var canCommit: Bool
        public var reason: String?
        public var person: String?
        public var fingerprint: String?
    }
    public var sessionId: String
    public var revision: Int
    public var changed: Bool
    public var diff: String?
    public var uncommitted: [String]?
    public var baseSha: String?
    public var headSha: String?
    public var branch: String?
    public var commits: [Commit]?
    public var refusal: String?
    public var updatedAt: String?
    public var working: Bool?
    public var commitSigning: Signing?

    public static func decode(_ data: Data) throws -> AgentLiveDiff {
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(AgentLiveDiff.self, from: data)
    }
}

/// What the session card shows of a coding run's diff, kept up to date by polling.
public struct LiveDiffState: Equatable, Sendable {
    public var revision = -1
    public var files: [DiffFile] = []
    public var uncommitted: Set<String> = []
    public var commits: [AgentLiveDiff.Commit] = []
    public var branch: String?
    public var refusal: String?
    public var signing: AgentLiveDiff.Signing?
    public var updatedAt: String?
    public var working = false
    /// How many times the diff changed while I watched (the first load not counted).
    public var refreshes = 0

    public init() {}

    /// Take a poll's answer. Returns whether the diff changed.
    @discardableResult
    public mutating func apply(_ d: AgentLiveDiff) -> Bool {
        refusal = d.refusal
        signing = d.commitSigning ?? signing
        working = d.working ?? working
        guard d.changed, d.revision != revision else { return false }
        if revision >= 0 { refreshes += 1 }
        revision = d.revision
        files = UnifiedDiff.parse(d.diff ?? "")
        uncommitted = Set(d.uncommitted ?? [])
        commits = d.commits ?? []
        branch = d.branch
        updatedAt = d.updatedAt
        return true
    }

    public var isEmpty: Bool { files.isEmpty }
    public var additions: Int { files.reduce(0) { $0 + $1.additions } }
    public var deletions: Int { files.reduce(0) { $0 + $1.deletions } }

    /// "3 files +12 −4 · 2 uncommitted".
    public var summary: String {
        if files.isEmpty { return "No changes yet" }
        var s = "\(files.count) \(files.count == 1 ? "file" : "files") +\(additions) −\(deletions)"
        let u = files.filter { uncommitted.contains($0.path) }.count
        if u > 0 { s += " · \(u) uncommitted" }
        return s
    }

    /// Poll while the agent works; once it stopped, one last read is enough.
    public static func pollSeconds(working: Bool) -> Double? { working ? 2 : nil }
}

/// When the session card polls a coding run's live diff (REV-36). The card's polling task is
/// keyed on the session and whether it works, so a follow-up prompt that puts a finished
/// session back to work starts polling again; while either the server's last answer or the
/// synced session says the agent works, it keeps polling.
public enum LiveDiffPoll {
    public static func key(session: String, working: Bool) -> String { "\(session)|\(working ? "working" : "idle")" }

    /// Seconds to the next poll, or nil to stop after this read.
    public static func next(serverWorking: Bool?, sessionWorking: Bool) -> Double? {
        LiveDiffState.pollSeconds(working: serverWorking == true || sessionWorking)
    }
}

// MARK: - Conflicts (REV-38)

/// `GET …/conflicts`.
public struct PRConflicts: Decodable, Equatable, Sendable {
    public var repo: String
    public var number: Int
    public var url: String?
    public var title: String?
    public var conflicted: Bool
    public var head: String?
    public var base: String?
    public var files: [String]

    public init(repo: String, number: Int, url: String? = nil, title: String? = nil, conflicted: Bool, head: String?, base: String?, files: [String]) {
        self.repo = repo; self.number = number; self.url = url; self.title = title; self.conflicted = conflicted; self.head = head; self.base = base; self.files = files
    }

    public static func decode(_ data: Data) throws -> PRConflicts {
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(PRConflicts.self, from: data)
    }
}

public enum ConflictDraft {
    /// The header shows "Resolve conflicts" for an open pull request GitHub says conflicts.
    public static func shows(_ d: PullRequestDetail) -> Bool {
        d.state == "open" && d.merge.state.uppercased() == "DIRTY"
    }

    /// The agent chat draft the button opens (not sent until I send it).
    public static func text(_ c: PRConflicts) -> String {
        let head = c.head ?? "the branch"
        let base = c.base ?? "the base branch"
        var s = "Resolve the merge conflicts in \(c.repo)#\(c.number) (\(head) into \(base))"
        if let u = c.url { s += ": \(u)" }
        s += "\n\n"
        if c.files.isEmpty {
            s += "GitHub reports conflicts with \(base)."
        } else {
            s += "Files changed on both sides since the branch split:\n" + c.files.map { "- \($0)" }.joined(separator: "\n")
        }
        s += "\n\nMerge \(base) into \(head), keep the intent of both changes, run the tests and push the result to \(head)."
        return s
    }
}

// MARK: - Calls

public enum AgentReviewAPI {
    public static func settings(_ c: ServerConfig, session: URLSession = .shared) async throws -> CodeReviewSettings {
        try CodeReviewSettings.decode(try await PRActions.send(c, "/api/code-review/settings", method: "GET", body: nil, session: session))
    }

    public static func updateSettings(_ c: ServerConfig, _ change: CodeReviewSettingsChange, session: URLSession = .shared) async throws -> CodeReviewSettings {
        try CodeReviewSettings.decode(try await PRActions.send(c, "/api/code-review/settings", method: "PUT", body: change.body, session: session))
    }

    public static func guidePath(_ ref: PRRef, refresh: Bool = false) -> String {
        var q: [(String, String)] = []
        if let h = ref.host { q.append(("host", h)) }
        if refresh { q.append(("refresh", "1")) }
        return ref.path + "/guide" + (q.isEmpty ? "" : "?" + PRChangesAPI.query(q))
    }

    public static func guide(_ c: ServerConfig, _ ref: PRRef, refresh: Bool = false, session: URLSession = .shared) async throws -> PRGuide {
        try PRGuide.decode(try await PRActions.send(c, guidePath(ref, refresh: refresh), method: "GET", body: nil, session: session))
    }

    /// My reviewed files on the pull request.
    public static func reviewed(_ c: ServerConfig, _ ref: PRRef, session: URLSession = .shared) async throws -> [String] {
        struct R: Decodable { var reviewed: [String] }
        return try JSONDecoder().decode(R.self, from: try await PRActions.send(c, ref.path + "/reviewed" + PRActions.q(ref), method: "GET", body: nil, session: session)).reviewed
    }

    /// Mark a file reviewed (or not); returns my reviewed files.
    public static func setReviewed(_ c: ServerConfig, _ ref: PRRef, path: String, reviewed: Bool, session: URLSession = .shared) async throws -> [String] {
        struct R: Decodable { var reviewed: [String] }
        let data = try await PRActions.send(c, ref.path + "/reviewed" + PRActions.q(ref), method: "PUT", body: ["path": path, "reviewed": reviewed], session: session)
        return try JSONDecoder().decode(R.self, from: data).reviewed
    }

    public static func conflicts(_ c: ServerConfig, _ ref: PRRef, session: URLSession = .shared) async throws -> PRConflicts {
        try PRConflicts.decode(try await PRActions.send(c, ref.path + "/conflicts" + PRActions.q(ref), method: "GET", body: nil, session: session))
    }

    private struct KeyReply: Decodable { var key: SigningKey? }

    private static func key(_ data: Data) throws -> SigningKey? {
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(KeyReply.self, from: data).key
    }

    public static func signingKey(_ c: ServerConfig, session: URLSession = .shared) async throws -> SigningKey? {
        try key(try await PRActions.send(c, "/api/account/signing-key", method: "GET", body: nil, session: session))
    }

    public static func createSigningKey(_ c: ServerConfig, session: URLSession = .shared) async throws -> SigningKey? {
        try key(try await PRActions.send(c, "/api/account/signing-key", method: "POST", body: [:], session: session))
    }

    public static func removeSigningKey(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await PRActions.send(c, "/api/account/signing-key", method: "DELETE", body: nil, session: session)
    }

    public static func liveDiffPath(session id: String, since: Int?) -> String {
        "/api/agent-sessions/\(id)/diff" + (since.map { "?since=\($0)" } ?? "")
    }

    public static func liveDiff(_ c: ServerConfig, session id: String, since: Int? = nil, session: URLSession = .shared) async throws -> AgentLiveDiff {
        try AgentLiveDiff.decode(try await PRActions.send(c, liveDiffPath(session: id, since: since), method: "GET", body: nil, session: session))
    }
}
