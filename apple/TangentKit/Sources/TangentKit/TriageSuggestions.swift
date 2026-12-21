import Foundation

// Triage suggestions (AI-43 to AI-50; server/src/triage_ai/): what the issue's suggestion pane,
// the composer's quick suggestions and the suggestion settings read and send.

// MARK: Suggestions on an issue

public struct TriageSuggestions: Equatable, Sendable {
    public var issueId: String
    /// Suggestions are on for the issue's team (workspace on and the team not opted out).
    public var enabled: Bool
    public var workspaceEnabled: Bool
    /// A run is on its way without anyone asking (a triage arrival since suggestions were
    /// switched on). False for issues from before: only "Find suggestions" starts theirs.
    public var runExpected: Bool
    public var run: Run?
    public var suggestions: [Suggestion]

    public struct Run: Equatable, Sendable {
        public enum Status: String, Sendable { case queued, processing, done, failed }
        public var id: String
        /// `triage` (arrived in triage) or `manual` ("Find suggestions").
        public var trigger: String
        public var status: Status
        /// The steps so far, readable while the run is still processing.
        public var log: [String]
        public var reasoning: String?
        public var error: String?
        public var model: String?
    }

    public enum Kind: String, Sendable, CaseIterable { case duplicate, related, team, project, assignee, label }
    public enum State: String, Sendable { case pending, accepted, declined, autoApplied = "auto_applied", superseded }

    public struct Suggestion: Equatable, Sendable, Identifiable {
        public var id: String
        public var kind: Kind
        public var valueId: String
        public var valueName: String
        /// The issue identifier, for duplicates and related issues.
        public var identifier: String?
        public var color: String?
        public var stateType: String?
        public var reason: String
        public var score: Double?
        /// `show` or `auto_apply`: the team's behaviour for this value.
        public var mode: String
        public var state: State
        public var decidedBy: String?
    }

    public init(issueId: String, enabled: Bool = false, workspaceEnabled: Bool = false, runExpected: Bool = false, run: Run? = nil, suggestions: [Suggestion] = []) {
        self.issueId = issueId; self.enabled = enabled; self.workspaceEnabled = workspaceEnabled; self.runExpected = runExpected; self.run = run; self.suggestions = suggestions
    }

    public static func decode(_ data: Data) throws -> TriageSuggestions {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw TriageAIError.message("Unexpected answer from the server") }
        let run = (o["run"] as? [String: Any]).map { r in
            Run(id: r["id"] as? String ?? "", trigger: r["trigger"] as? String ?? "triage", status: Run.Status(rawValue: r["status"] as? String ?? "") ?? .queued,
                log: r["log"] as? [String] ?? [], reasoning: r["reasoning"] as? String, error: r["error"] as? String, model: r["model"] as? String)
        }
        let list: [Suggestion] = (o["suggestions"] as? [[String: Any]] ?? []).compactMap { s in
            guard let kind = Kind(rawValue: s["kind"] as? String ?? "") else { return nil }
            let v = s["value"] as? [String: Any] ?? [:]
            return Suggestion(id: s["id"] as? String ?? "", kind: kind, valueId: s["value_id"] as? String ?? "", valueName: v["name"] as? String ?? "Unknown",
                              identifier: v["identifier"] as? String, color: v["color"] as? String, stateType: v["state_type"] as? String,
                              reason: s["reason"] as? String ?? "", score: s["score"] as? Double, mode: s["mode"] as? String ?? "show",
                              state: State(rawValue: s["state"] as? String ?? "") ?? .pending, decidedBy: s["decided_by"] as? String)
        }
        return TriageSuggestions(issueId: o["issue_id"] as? String ?? "", enabled: o["enabled"] as? Bool ?? false,
                                 workspaceEnabled: o["workspace_enabled"] as? Bool ?? false, runExpected: o["run_expected"] as? Bool ?? false, run: run, suggestions: list)
    }
}

public enum TriageAIError: Error, LocalizedError, Equatable {
    case message(String)
    public var errorDescription: String? { if case .message(let m) = self { m } else { nil } }
}

/// What the pane under the issue title shows.
public enum TriageSuggestionPane: Equatable, Sendable {
    /// Nothing: suggestions are off, or the issue isn't in triage and was never looked at.
    case hidden
    /// In triage of a team with suggestions on; its run is on its way.
    case waiting
    /// In triage of a team with suggestions on, but no run is coming (the issue arrived before
    /// suggestions were switched on): the pane offers "Find suggestions".
    case notLooked
    /// The run's steps so far.
    case processing(lines: [String])
    case ready([TriageSuggestions.Suggestion])
    /// Done, and nothing is left to decide.
    case empty
    case failed(String)
}

public enum TriageSuggestionRules {
    public static func pane(_ s: TriageSuggestions, inTriage: Bool) -> TriageSuggestionPane {
        guard let run = s.run else {
            guard s.enabled && inTriage else { return .hidden }
            return s.runExpected ? .waiting : .notLooked
        }
        switch run.status {
        case .queued, .processing: return .processing(lines: run.log)
        case .failed: return .failed(run.error ?? "Suggestions could not be made.")
        case .done:
            let chips = s.suggestions.filter { $0.state == .pending || $0.state == .autoApplied }
            return chips.isEmpty ? .empty : .ready(chips)
        }
    }

    /// The pane keeps asking the server while a run is coming or under way, and only then.
    public static func shouldPoll(_ pane: TriageSuggestionPane) -> Bool {
        switch pane {
        case .waiting, .processing: true
        default: false
        }
    }

    public static func propertyName(_ k: TriageSuggestions.Kind) -> String {
        switch k {
        case .duplicate: "Duplicate"
        case .related: "Related"
        case .team: "Team"
        case .project: "Project"
        case .assignee: "Assignee"
        case .label: "Label"
        }
    }

    /// The chip's text.
    public static func title(_ s: TriageSuggestions.Suggestion) -> String {
        switch s.kind {
        case .duplicate: "Duplicate of \(s.identifier ?? s.valueName)"
        case .related: "Related to \(s.identifier ?? s.valueName)"
        default: s.valueName
        }
    }

    public static func reason(_ s: TriageSuggestions.Suggestion) -> String {
        let r = s.reason.trimmingCharacters(in: .whitespacesAndNewlines)
        return r.isEmpty ? "No reason given." : r
    }

    /// The small note beside a chip.
    public static func badge(_ s: TriageSuggestions.Suggestion) -> String? {
        if s.state == .autoApplied { return "Applied automatically" }
        if s.kind == .duplicate || s.kind == .related, let score = s.score { return "\(Int((score * 100).rounded()))% similar" }
        return nil
    }
}

extension TriageSuggestions.Suggestion {
    /// Still waiting for someone to accept or decline it.
    public var actionable: Bool { state == .pending }
}

/// Per-chip state in the pane: a decision in flight, its error, and which reasons are open.
public struct TriageChipState: Equatable, Sendable {
    public enum Phase: Equatable, Sendable { case idle, accepting, declining }
    public var phases: [String: Phase] = [:]
    public var errors: [String: String] = [:]
    public var expanded: Set<String> = []
    public init() {}

    public func phase(_ id: String) -> Phase { phases[id] ?? .idle }
    public func busy(_ id: String) -> Bool { phase(id) != .idle }
    public mutating func begin(_ id: String, accept: Bool) {
        phases[id] = accept ? .accepting : .declining
        errors[id] = nil
    }
    public mutating func finished(_ id: String, error: String?) {
        phases[id] = nil
        errors[id] = error
    }
    public mutating func toggleReason(_ id: String) {
        if expanded.contains(id) { expanded.remove(id) } else { expanded.insert(id) }
    }
}

// MARK: Quick suggestions (AI-50)

public struct QuickHints: Equatable, Sendable {
    public struct Hint: Equatable, Sendable, Identifiable {
        public var property: String
        public var valueId: String
        public var valueName: String
        public var color: String?
        public var weight: Double
        public var count: Int
        public var of: Int
        public var id: String { "\(property):\(valueId)" }
    }
    public struct Similar: Equatable, Sendable {
        public var issueId: String
        public var identifier: String
        public var title: String
        public var score: Double
    }
    public var hints: [Hint]
    public var similar: [Similar]
    public init(hints: [Hint] = [], similar: [Similar] = []) { self.hints = hints; self.similar = similar }

    public static func decode(_ data: Data) throws -> QuickHints {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw TriageAIError.message("Unexpected answer from the server") }
        let hints = (o["hints"] as? [[String: Any]] ?? []).map { h in
            let v = h["value"] as? [String: Any] ?? [:]
            return Hint(property: h["property"] as? String ?? "", valueId: h["value_id"] as? String ?? "", valueName: v["name"] as? String ?? "",
                        color: v["color"] as? String, weight: h["weight"] as? Double ?? 0, count: h["count"] as? Int ?? 0, of: h["of"] as? Int ?? 0)
        }
        let similar = (o["similar"] as? [[String: Any]] ?? []).map { s in
            Similar(issueId: s["issue_id"] as? String ?? "", identifier: s["identifier"] as? String ?? "", title: s["title"] as? String ?? "", score: s["score"] as? Double ?? 0)
        }
        return QuickHints(hints: hints, similar: similar)
    }
}

public enum QuickHintRules {
    /// Strong enough to show in the composer and at the top of a property menu.
    public static let minWeight = 0.3

    public static func worthAsking(_ text: String) -> Bool {
        text.split(whereSeparator: { !$0.isLetter && !$0.isNumber }).filter { $0.count >= 3 }.count >= 2
    }

    /// The composer's chips: the best assignee and project, then labels, leaving out what the
    /// draft already has.
    public static func chips(_ h: QuickHints, assigneeId: String?, labelIds: [String], projectId: String?) -> [QuickHints.Hint] {
        let strong = h.hints.filter { $0.weight >= minWeight }
        var out: [QuickHints.Hint] = []
        if assigneeId == nil, let a = strong.first(where: { $0.property == "assignee" }) { out.append(a) }
        if projectId == nil, let p = strong.first(where: { $0.property == "project" }) { out.append(p) }
        out += strong.filter { $0.property == "label" && !labelIds.contains($0.valueId) }.prefix(3)
        return out
    }

    /// Value ids a property menu lists first under "Suggestions".
    public static func suggested(_ h: QuickHints, property: String) -> [String] {
        h.hints.filter { $0.property == property && $0.weight >= minWeight }.map(\.valueId)
    }
}

// MARK: Settings (AI-45, AI-46, AI-48)

public enum TriageAIMode: String, Sendable, CaseIterable { case show, hide, autoApply = "auto_apply" }

public struct TriageAIBehaviour: Equatable, Sendable {
    public var mode: TriageAIMode
    public var values: [String: TriageAIMode]
    public var from: String?
    public var fromName: String?
    public init(mode: TriageAIMode = .show, values: [String: TriageAIMode] = [:], from: String? = nil, fromName: String? = nil) {
        self.mode = mode; self.values = values; self.from = from; self.fromName = fromName
    }
    static func decode(_ o: [String: Any]) -> TriageAIBehaviour {
        TriageAIBehaviour(mode: TriageAIMode(rawValue: o["mode"] as? String ?? "") ?? .show,
                          values: (o["values"] as? [String: String] ?? [:]).compactMapValues { TriageAIMode(rawValue: $0) },
                          from: o["from"] as? String, fromName: o["from_name"] as? String)
    }
}

public struct TriageAIWorkspace: Equatable, Sendable {
    public var enabled: Bool
    public var guidance: String
    public init(enabled: Bool = false, guidance: String = "") { self.enabled = enabled; self.guidance = guidance }
    public static func decode(_ data: Data) throws -> TriageAIWorkspace {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw TriageAIError.message("Unexpected answer from the server") }
        return TriageAIWorkspace(enabled: o["enabled"] as? Bool ?? false, guidance: o["guidance"] as? String ?? "")
    }
}

/// How similar issues are found for duplicate and related detection (AI-47): by meaning with an
/// embeddings model on one of the workspace's AI connections, or by shared wording.
public struct TriageSimilarity: Equatable, Sendable {
    public var semantic: Bool
    public var providerId: String?
    public var provider: String?
    public var model: String?
    public var minSimilarity: Double
    public init(semantic: Bool = false, providerId: String? = nil, provider: String? = nil, model: String? = nil, minSimilarity: Double = 0.55) {
        self.semantic = semantic; self.providerId = providerId; self.provider = provider; self.model = model; self.minSimilarity = minSimilarity
    }
    public static func decode(_ data: Data) throws -> TriageSimilarity {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw TriageAIError.message("Unexpected answer from the server") }
        return TriageSimilarity(semantic: o["mode"] as? String == "semantic", providerId: o["provider_id"] as? String, provider: o["provider"] as? String, model: o["model"] as? String, minSimilarity: o["min_similarity"] as? Double ?? 0.55)
    }
    /// "By meaning, with embed-small on Embeddings".
    public var line: String {
        guard semantic, let model else { return "By shared wording (built in)" }
        return "By meaning, with \(model)\(provider.map { " on \($0)" } ?? "")"
    }
    /// Connection kinds that serve the OpenAI embeddings API.
    public static func servesEmbeddings(_ kind: String) -> Bool { kind == "openai" || kind == "openai_compatible" }
    public static func body(providerId: String?, model: String) -> [String: Any] {
        guard let providerId else { return ["provider_id": NSNull()] }
        return ["provider_id": providerId, "model": model.trimmingCharacters(in: .whitespaces)]
    }
}

public struct TriageAITeam: Equatable, Sendable {
    public struct Own: Equatable, Sendable {
        public var enabled: Bool?
        public var scope: String?
        public var guidance: String
        public var behaviours: [String: TriageAIBehaviour]
    }
    public struct Effective: Equatable, Sendable {
        public var workspaceEnabled: Bool
        public var enabled: Bool
        public var enabledFromName: String?
        public var scope: String
        public var scopeFromName: String?
        public var behaviours: [String: TriageAIBehaviour]
        /// Most local first: (level, text).
        public var guidance: [(level: String, text: String)]
        public static func == (a: Effective, b: Effective) -> Bool {
            a.workspaceEnabled == b.workspaceEnabled && a.enabled == b.enabled && a.enabledFromName == b.enabledFromName && a.scope == b.scope
                && a.scopeFromName == b.scopeFromName && a.behaviours == b.behaviours && a.guidance.map(\.text) == b.guidance.map(\.text)
        }
    }
    public var teamId: String
    public var parentTeamId: String?
    public var mayEdit: Bool
    public var own: Own
    public var effective: Effective

    public static func decode(_ data: Data) throws -> TriageAITeam {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw TriageAIError.message("Unexpected answer from the server") }
        let own = o["own"] as? [String: Any] ?? [:]
        let eff = o["effective"] as? [String: Any] ?? [:]
        return TriageAITeam(
            teamId: o["team_id"] as? String ?? "", parentTeamId: o["parent_team_id"] as? String, mayEdit: o["may_edit"] as? Bool ?? false,
            own: Own(enabled: own["enabled"] as? Bool, scope: own["scope"] as? String, guidance: own["guidance"] as? String ?? "",
                     behaviours: (own["behaviours"] as? [String: [String: Any]] ?? [:]).mapValues(TriageAIBehaviour.decode)),
            effective: Effective(workspaceEnabled: eff["workspace_enabled"] as? Bool ?? false, enabled: eff["enabled"] as? Bool ?? false,
                                 enabledFromName: eff["enabled_from_name"] as? String, scope: eff["scope"] as? String ?? "workspace",
                                 scopeFromName: eff["scope_from_name"] as? String,
                                 behaviours: (eff["behaviours"] as? [String: [String: Any]] ?? [:]).mapValues(TriageAIBehaviour.decode),
                                 guidance: (eff["guidance"] as? [[String: Any]] ?? []).map { (level: $0["level"] as? String ?? "", text: $0["text"] as? String ?? "") }))
    }
}

public enum TriageAIRules {
    public static let properties = ["team", "project", "assignee", "label"]
    public static let guidanceLimit = 2000

    public static func propertyTitle(_ p: String) -> String {
        switch p {
        case "team": "Teams"
        case "project": "Projects"
        case "assignee": "Assignees"
        default: "Labels"
        }
    }

    public static func modeTitle(_ m: TriageAIMode) -> String {
        switch m {
        case .show: "Show"
        case .hide: "Hide"
        case .autoApply: "Auto-apply"
        }
    }

    public static func scopeTitle(_ s: String) -> String { s == "team" ? "This team and its sub-teams" : "All teams" }

    /// Under a property's menu when its behaviour comes from a team above.
    public static func inheritedLine(_ t: TriageAITeam, property: String) -> String? {
        guard let b = t.effective.behaviours[property], let from = b.from, from != t.teamId, let name = b.fromName else { return nil }
        return "Inherited from \(name)"
    }

    public static func optOutLine(_ t: TriageAITeam) -> String? {
        guard t.effective.workspaceEnabled, !t.effective.enabled else { return nil }
        if t.own.enabled == false { return "Turned off for this team" }
        return t.effective.enabledFromName.map { "Turned off by \($0)" } ?? "Turned off"
    }

    /// `PUT /api/teams/{id}/triage-ai` for one property; `mode == nil` clears it (inherit).
    public static func behaviourBody(property: String, mode: TriageAIMode?, values: [String: TriageAIMode]) -> [String: Any] {
        guard let mode else { return ["behaviours": [property: NSNull()]] }
        return ["behaviours": [property: ["mode": mode.rawValue, "values": values.mapValues(\.rawValue)]]]
    }

    public static func guidanceFits(_ s: String) -> Bool { s.count <= guidanceLimit }
}

// MARK: API

extension SyncEngine {
    private func triageCall(_ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> Data {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: data) else { throw TriageAIError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw TriageAIError.message(message ?? "Server returned \(status)")
        }
        return answer
    }

    public func triageSuggestions(issue: String) async throws -> TriageSuggestions {
        try TriageSuggestions.decode(try await triageCall("/api/issues/\(issue)/suggestions"))
    }

    /// "Find suggestions" (AI-49): runs in the background; poll `triageSuggestions`.
    public func findSuggestions(issue: String) async throws -> TriageSuggestions {
        try TriageSuggestions.decode(try await triageCall("/api/issues/\(issue)/suggestions/run", method: "POST", body: [:]))
    }

    public func decideSuggestion(_ id: String, accept: Bool) async throws -> TriageSuggestions {
        try TriageSuggestions.decode(try await triageCall("/api/suggestions/\(id)/\(accept ? "accept" : "decline")", method: "POST", body: [:]))
    }

    public func quickHints(team: String, text: String, issue: String? = nil) async throws -> QuickHints {
        var c = URLComponents()
        c.queryItems = [URLQueryItem(name: "team_id", value: team), URLQueryItem(name: "text", value: String(text.prefix(4000)))] + (issue.map { [URLQueryItem(name: "issue_id", value: $0)] } ?? [])
        return try QuickHints.decode(try await triageCall("/api/triage-ai/hints?\(c.percentEncodedQuery ?? "")"))
    }

    public func triageSimilarity() async throws -> TriageSimilarity {
        try TriageSimilarity.decode(try await triageCall("/api/triage-ai/similarity"))
    }

    public func setTriageSimilarity(providerId: String?, model: String) async throws -> TriageSimilarity {
        try TriageSimilarity.decode(try await triageCall("/api/triage-ai/similarity", method: "PUT", body: TriageSimilarity.body(providerId: providerId, model: model)))
    }

    public func triageAIWorkspace() async throws -> TriageAIWorkspace {
        try TriageAIWorkspace.decode(try await triageCall("/api/triage-ai/settings"))
    }

    public func setTriageAIWorkspace(enabled: Bool? = nil, guidance: String? = nil) async throws -> TriageAIWorkspace {
        var body: [String: Any] = [:]
        if let enabled { body["enabled"] = enabled }
        if let guidance { body["guidance"] = guidance }
        return try TriageAIWorkspace.decode(try await triageCall("/api/triage-ai/settings", method: "PUT", body: body))
    }

    public func triageAITeam(_ team: String) async throws -> TriageAITeam {
        try TriageAITeam.decode(try await triageCall("/api/teams/\(team)/triage-ai"))
    }

    public func updateTriageAITeam(_ team: String, body: [String: Any]) async throws -> TriageAITeam {
        try TriageAITeam.decode(try await triageCall("/api/teams/\(team)/triage-ai", method: "PUT", body: body))
    }
}
