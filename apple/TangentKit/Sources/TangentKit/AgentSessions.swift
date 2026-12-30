import Foundation

// Agent apps (`server/src/agent_apps/`): outside agents installed for the workspace, the issues
// delegated to them, and their sessions. `agent_sessions` and `agent_activities` rows sync like
// any entity (only the server writes them); replying, choosing an option, stopping and
// dismissing go over HTTP (`AgentAppsAPI`), as do the installed-agents list and agent guidance.

/// Where a session stands.
public enum AgentSessionStatus: String, Sendable, CaseIterable {
    /// `unresponsive`: the agent hasn't answered within 10 seconds of being prompted. A soft state: nothing has ended, and its next activity makes it active again.
    case pending, active, awaitingInput, complete, error, stale, stopping, unresponsive

    public var label: String {
        switch self {
        case .pending: "Starting"
        case .active: "Working"
        case .awaitingInput: "Needs input"
        case .complete: "Done"
        case .error: "Failed"
        case .stale: "Stopped responding"
        case .stopping: "Stopping"
        case .unresponsive: "Not responding"
        }
    }

    /// The agent is (or should be) doing something now.
    public var isWorking: Bool { [.pending, .active, .stopping].contains(self) }
    /// Ended: nothing more happens until someone prompts it again.
    public var isEnded: Bool { [.complete, .error, .stale].contains(self) }
}

public struct AgentPlanStep: Equatable, Sendable {
    public enum Status: String, Sendable { case pending, inProgress, completed, canceled }
    public var content: String
    public var status: Status
}

public struct AgentLink: Equatable, Sendable {
    public var label: String
    public var url: String
}

public struct AgentSession: Identifiable, Equatable, Sendable {
    public static let entity = "agent_sessions"
    public let id: String
    public var appUserId: String
    public var issueId: String?
    public var teamId: String?
    /// The root comment of the session's thread, and the comment that started it.
    public var commentId: String?
    public var sourceCommentId: String?
    public var creatorId: String?
    /// `mention`, `delegation` or `api`.
    public var source: String
    public var status: AgentSessionStatus
    public var summary: String?
    public var plan: [AgentPlanStep]
    public var externalLinks: [AgentLink]
    public var createdAt: Date
    public var updatedAt: Date
    public var startedAt: Date?
    public var endedAt: Date?
    public var dismissedAt: Date?
    /// When the server found the agent not answering (`unresponsive_at`); nil once it answers.
    public var unresponsiveAt: Date?

    /// Over: done, failed, or ended because its agent can no longer work on the issue (`stale`
    /// with `ended_at`). A session that went `stale` from 30 minutes of silence is not: the
    /// agent's next activity, or a person's reply, revives it.
    public var isEnded: Bool { status == .stale ? endedAt != nil : status.isEnded }

    public init?(row: Row) {
        guard let id = row["id"]?.string, let app = row["app_user_id"]?.string else { return nil }
        self.id = id
        appUserId = app
        issueId = row["issue_id"]?.string
        teamId = row["team_id"]?.string
        commentId = row["comment_id"]?.string
        sourceCommentId = row["source_comment_id"]?.string
        creatorId = row["creator_id"]?.string
        source = row["source"]?.string ?? "api"
        var st = AgentSessionStatus(rawValue: row["status"]?.string ?? "") ?? .pending
        // The server marks a session waiting on its agent (pending or stopping) with
        // `unresponsive_at`, leaving its status as it is; the agent's next activity clears it.
        unresponsiveAt = Dates.parse(row["unresponsive_at"]?.string)
        if unresponsiveAt != nil, [.pending, .active, .stopping].contains(st) { st = .unresponsive }
        status = st
        summary = row["summary"]?.string
        plan = (row["plan"]?.object?["entries"]?.array ?? []).compactMap { e in
            guard let o = e.object, let c = o["content"]?.string, let s = AgentPlanStep.Status(rawValue: o["status"]?.string ?? "") else { return nil }
            return AgentPlanStep(content: c, status: s)
        }
        externalLinks = (row["external_links"]?.array ?? []).compactMap { e in
            guard let o = e.object, let u = o["url"]?.string else { return nil }
            return AgentLink(label: o["label"]?.string ?? u, url: u)
        }
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        updatedAt = Dates.parse(row["updated_at"]?.string) ?? createdAt
        startedAt = Dates.parse(row["started_at"]?.string)
        endedAt = Dates.parse(row["ended_at"]?.string)
        dismissedAt = Dates.parse(row["dismissed_at"]?.string)
    }
}

/// One choice an agent offers (`select` signal).
public struct AgentOption: Equatable, Sendable {
    public var value: String
    public var label: String
}

public struct AgentActivity: Identifiable, Equatable, Sendable {
    public static let entity = "agent_activities"
    public enum Kind: String, Sendable { case thought, action, elicitation, response, error, prompt }
    public let id: String
    public var sessionId: String
    public var userId: String?
    public var kind: Kind
    public var body: String
    public var action: String?
    public var parameter: String?
    public var result: String?
    public var ephemeral: Bool
    /// `stop`, `auth`, `select` or `continue`.
    public var signal: String?
    public var options: [AgentOption]
    /// An account-linking request: where to go, for whom (nil: anyone), and the provider.
    public var authURL: String?
    public var authUserId: String?
    public var providerName: String?
    public var commentId: String?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let sid = row["session_id"]?.string, let k = Kind(rawValue: row["type"]?.string ?? "") else { return nil }
        self.id = id
        sessionId = sid
        userId = row["user_id"]?.string
        kind = k
        body = row["body"]?.string ?? ""
        action = row["action"]?.string
        parameter = row["parameter"]?.string
        result = row["result"]?.string
        ephemeral = row["ephemeral"]?.bool ?? false
        signal = row["signal"]?.string
        let meta = row["signal_metadata"]?.object ?? [:]
        options = (meta["options"]?.array ?? []).compactMap { o in
            guard let v = o.object?["value"]?.string else { return nil }
            return AgentOption(value: v, label: o.object?["label"]?.string ?? v)
        }
        authURL = meta["url"]?.string
        authUserId = meta["userId"]?.string
        providerName = meta["providerName"]?.string
        commentId = row["comment_id"]?.string
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// What the session panel shows and offers, worked out from the synced rows.
public enum AgentSessionRules {
    /// The timeline: oldest first; an ephemeral entry shows only while it is the newest.
    public static func visible(_ activities: [AgentActivity]) -> [AgentActivity] {
        guard let last = activities.last else { return [] }
        return activities.filter { !$0.ephemeral || $0.id == last.id }
    }

    /// The option picker to show: the newest entry is an open `select` elicitation.
    public static func pendingChoice(_ session: AgentSession, _ activities: [AgentActivity]) -> AgentActivity? {
        guard session.status == .awaitingInput, session.dismissedAt == nil,
              let last = activities.last(where: { !$0.ephemeral }), last.kind == .elicitation, last.signal == "select", !last.options.isEmpty else { return nil }
        return last
    }

    /// The account-linking prompt to show `me`, if the newest entry asks for one.
    public static func pendingAuth(_ session: AgentSession, _ activities: [AgentActivity], me: String?) -> AgentActivity? {
        guard session.dismissedAt == nil, let last = activities.last(where: { !$0.ephemeral }), last.kind == .elicitation, last.signal == "auth", last.authURL != nil else { return nil }
        if let who = last.authUserId, who != me { return nil }
        return last
    }

    /// Stop is offered while the agent is working, waiting or not answering.
    public static func canStop(_ session: AgentSession) -> Bool {
        session.dismissedAt == nil && [.pending, .active, .awaitingInput, .unresponsive].contains(session.status)
    }

    public static func canRestartOnDefault(_ session: AgentSession, me: String?, activities: [AgentActivity]) -> Bool {
        session.source == "coding" && me != nil && session.creatorId == me && session.dismissedAt == nil
            && (session.status == .complete || session.status == .error)
            && activities.contains { $0.sessionId == session.id && $0.kind == .action && $0.signal == "fast_model" }
            && !activities.contains { $0.sessionId == session.id && $0.signal == "read_only" }
    }

    /// Hosted coding jobs accept steering only from the requester, until publication begins.
    public static func canPrompt(_ session: AgentSession, me: String? = nil, activities: [AgentActivity] = []) -> Bool {
        if session.source == "coding" {
            return me != nil && me == session.creatorId && canStop(session)
                && !activities.contains(where: { $0.signal == "publishing" })
        }
        return session.dismissedAt == nil && !(session.status == .stale && session.endedAt != nil)
    }

    /// The status pill's text. An ended session whose last word was an error shows that error
    /// (one line, shortened), not a generic "Failed" or "Ended"; a session that isn't
    /// answering says "Not responding"; one that went quiet (`stale`, not ended) waits for a
    /// reply; a revived one reads as working again.
    public static func statusText(_ session: AgentSession, _ activities: [AgentActivity]) -> String {
        if session.status == .stale && session.endedAt == nil {
            return session.source == "coding" ? "Expired · start a new session" : "Waiting · reply to resume"
        }
        if session.isEnded, session.status != .complete,
           let last = activities.last(where: { !$0.ephemeral }), last.kind == .error {
            let line = last.body.split(whereSeparator: \.isNewline).first.map(String.init)?.trimmingCharacters(in: .whitespaces) ?? ""
            if !line.isEmpty { return line.count > 120 ? String(line.prefix(119)) + "…" : line }
        }
        if session.status == .stale { return "Ended" }
        return session.status.label
    }

    /// Completed steps and all steps (canceled steps don't count).
    public static func progress(_ plan: [AgentPlanStep]) -> (done: Int, total: Int) {
        let counted = plan.filter { $0.status != .canceled }
        return (counted.filter { $0.status == .completed }.count, counted.count)
    }

    /// Counts are shared on the issue. Paths and code stay in the repository review.
    public static func proposedChanges(_ a: AgentActivity) -> String? {
        guard a.kind == .action, a.userId == "tangent-hosted-coder", a.action == "Proposed changes",
              let counts = a.parameter, !counts.isEmpty else { return nil }
        return counts
    }

    /// One line for an action: "Searched resume_token".
    public static func actionLine(_ a: AgentActivity) -> String {
        let p = (a.parameter ?? "").trimmingCharacters(in: .whitespaces)
        return p.isEmpty ? (a.action ?? "") : "\(a.action ?? "") \(p)"
    }

    /// The header line: the session's title, or where it came from.
    public static func title(_ s: AgentSession, agent: String) -> String {
        if let t = s.summary, !t.isEmpty { return t }
        switch s.source {
        case "mention": return "\(agent) was mentioned"
        case "delegation", "coding": return "Delegated to \(agent)"
        default: return "\(agent) session"
        }
    }

    /// The agents that can be delegated an issue in `team`: active installed agents with
    /// `app:assignable` whose reach includes it, not paused, and open to everyone or to `me`.
    /// Without `me` only agents that work for everyone, as for a rule: it acts for nobody.
    public static func agents(_ users: [User], team: String, me: String? = nil) -> [User] {
        users.filter { $0.isAgent && $0.active && $0.agentAssignable && !$0.agentPaused && ($0.agentOnlyFor == nil || $0.agentOnlyFor == me) && ($0.agentTeams == nil || $0.agentTeams!.contains(team)) }.sorted { $0.name < $1.name }
    }
}

extension Workspace {
    /// Every session I can see.
    public var agentSessions: [AgentSession] {
        indexed("agent_sessions", on: [AgentSession.entity]) { rawRows(AgentSession.entity).values.compactMap(AgentSession.init(row:)) }
    }

    /// Activities by session, oldest first.
    public var agentActivitiesBySession: [String: [AgentActivity]] {
        indexed("agent_activities", on: [AgentActivity.entity]) {
            Dictionary(grouping: rawRows(AgentActivity.entity).values.compactMap(AgentActivity.init(row:)), by: \.sessionId)
                .mapValues { $0.sorted { ($0.createdAt, $0.id) < ($1.createdAt, $1.id) } }
        }
    }

    /// An issue's sessions, oldest first; dismissed ones only when `dismissed`.
    public func agentSessions(issue: String, dismissed: Bool = false) -> [AgentSession] {
        agentSessions.filter { $0.issueId == issue && (dismissed || $0.dismissedAt == nil) }.sorted { ($0.createdAt, $0.id) < ($1.createdAt, $1.id) }
    }

    public func agentActivities(session: String) -> [AgentActivity] {
        agentActivitiesBySession[session] ?? []
    }

    /// Installed agents (their app users), by name.
    public var agentUsers: [User] {
        users.values.filter { $0.isAgent && $0.active }.sorted { $0.name < $1.name }
    }

    /// Agents the @-mention picker offers: installed with `app:mentionable`.
    public var mentionableAgents: [User] { agentUsers.filter(\.agentMentionable) }

    /// Delegate an issue to an agent (nil removes the delegate); a person stays assignee.
    public func setDelegate(_ issueIds: [String], to agent: String?) {
        updateIssues(issueIds, ["delegate_id": .from(agent)])
    }

    /// Issues delegated to `agent` (not trashed or archived), newest first.
    public func delegatedIssues(_ agent: String) -> [Issue] {
        issues.values.filter { $0.delegateId == agent && $0.archivedAt == nil }.sorted { $0.updatedAt > $1.updatedAt }
    }

    /// An agent's sessions, newest first.
    public func agentSessions(agent: String) -> [AgentSession] {
        agentSessions.filter { $0.appUserId == agent }.sorted { $0.createdAt > $1.createdAt }
    }
}

// MARK: HTTP

public struct InstalledAgent: Decodable, Equatable, Identifiable, Sendable {
    public var id: String { clientId }
    public var clientId: String
    public var userId: String
    public var name: String
    public var description: String?
    public var developer: String?
    public var iconUrl: String?
    public var scopes: [String]
    public var mentionable: Bool
    public var assignable: Bool
    /// nil: every team.
    public var teams: [String]?
    public var hiddenTeams: Int
    public var installedBy: String?
    public var installedAt: String
    public var openSessions: Int
    public var delegatedIssues: Int
}

public struct InstalledAgents: Decodable, Equatable, Sendable {
    public var agents: [InstalledAgent]
    public var canManage: Bool
}

public struct AgentGuidanceState: Decodable, Equatable, Sendable {
    public struct Workspace: Decodable, Equatable, Sendable {
        public var body: String
        public var updatedBy: String?
        public var updatedAt: String?
        public var canEdit: Bool
    }
    public struct Team: Decodable, Equatable, Sendable {
        public var teamId: String
        public var body: String
        public var updatedBy: String?
        public var updatedAt: String?
    }
    public var workspace: Workspace
    public var teams: [Team]
    public var editableTeams: [String]

    public func body(team: String?) -> String {
        guard let team else { return workspace.body }
        return teams.first { $0.teamId == team }?.body ?? ""
    }
}

public struct AgentGuidanceRevision: Decodable, Equatable, Identifiable, Sendable {
    public var id: String
    public var body: String
    public var authorId: String?
    public var author: String?
    public var createdAt: String
}

public enum AgentAppsAPI {
    private static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    static func json(_ body: [String: Any]) -> Data { (try? JSONSerialization.data(withJSONObject: body)) ?? Data("{}".utf8) }

    private static func call<T: Decodable>(_ c: ServerConfig, _ path: String, _ method: String, _ body: Data?, _ type: T.Type, session: URLSession) async throws -> T {
        let data = try await Membership.send(c.url, path, method: method, body: body, token: c.token, session: session)
        return try decoder.decode(T.self, from: data)
    }

    public static func agents(_ c: ServerConfig, session: URLSession = .shared) async throws -> InstalledAgents {
        try await call(c, "/api/agents", "GET", nil, InstalledAgents.self, session: session)
    }

    /// `teams`: nil for every team.
    public static func setTeams(_ c: ServerConfig, client: String, teams: [String]?, session: URLSession = .shared) async throws -> InstalledAgents {
        try await call(c, "/api/agents/\(client)/teams", "PUT", json(["teams": teams.map { $0 as Any } ?? NSNull()]), InstalledAgents.self, session: session)
    }

    public static func uninstall(_ c: ServerConfig, client: String, session: URLSession = .shared) async throws -> InstalledAgents {
        try await call(c, "/api/agents/\(client)", "DELETE", nil, InstalledAgents.self, session: session)
    }

    public static func prompt(_ c: ServerConfig, session id: String, body: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent-sessions/\(id)/prompt", method: "POST", body: json(["body": body]), token: c.token, session: session)
    }

    public static func select(_ c: ServerConfig, session id: String, value: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent-sessions/\(id)/select", method: "POST", body: json(["value": value]), token: c.token, session: session)
    }

    public static func stop(_ c: ServerConfig, session id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent-sessions/\(id)/stop", method: "POST", body: json([:]), token: c.token, session: session)
    }

    public static func dismiss(_ c: ServerConfig, session id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent-sessions/\(id)/dismiss", method: "POST", body: json([:]), token: c.token, session: session)
    }

    public static func guidance(_ c: ServerConfig, session: URLSession = .shared) async throws -> AgentGuidanceState {
        try await call(c, "/api/agent-guidance", "GET", nil, AgentGuidanceState.self, session: session)
    }

    /// Save guidance for a team, or (nil) the workspace.
    public static func setGuidance(_ c: ServerConfig, team: String?, body: String, session: URLSession = .shared) async throws {
        let path = team.map { "/api/agent-guidance/teams/\($0)" } ?? "/api/agent/guidance/workspace"
        _ = try await Membership.send(c.url, path, method: "PUT", body: json(["body": body]), token: c.token, session: session)
    }

    struct Revisions: Decodable { var revisions: [AgentGuidanceRevision] }

    public static func revisions(_ c: ServerConfig, team: String?, session: URLSession = .shared) async throws -> [AgentGuidanceRevision] {
        try await call(c, "/api/agent-guidance/revisions" + (team.map { "?team=\($0)" } ?? ""), "GET", nil, Revisions.self, session: session).revisions
    }
}

/// Publisher projection only. Private handoff notes never enter the sync replica.
public struct AgentWorkItem: Identifiable, Decodable, Sendable {
    public struct Collaboration: Decodable, Sendable {
        public let together, requirePr: Bool
        public let assignment, peerStatus, peerSummary, peerEvidence, document, pullRequest: String?
        /// Why the lead went on without the teammates it was given.
        public let alone: String?
    }
    /// The lead, then every teammate with their own part and result.
    public struct Member: Identifiable, Decodable, Sendable {
        public let id, role, state: String
        public let name, assignment, summary, evidence: String?
        /// It should have started by now.
        public let late: Bool?
        /// False when it may not work on this now: paused, disconnected or not allowed any more.
        public let available: Bool?
    }
    /// Something only the person can do.
    public struct Need: Decodable, Sendable {
        /// `question`, `review`, `agent_stalled` or `not_started`.
        public let reason: String
        public let from, agent, question: String?
        /// The message to answer. Without it the lead waits, and the task itself takes the answer.
        public let replyTo: Int?

        public var text: String {
            switch reason {
            case "question": "\(from ?? "An agent") asks: \(question ?? "")"
            case "review": "Ready for your review"
            case "agent_stalled": "\(agent ?? "An agent") has stopped"
            default: "\(agent ?? "An agent") has not started. Its computer may be off"
            }
        }
    }
    /// What GitHub last said about the pull request.
    public struct PullRequest: Decodable, Sendable {
        public struct Checks: Decodable, Sendable {
            public let state: String
            public let failing: [String]?
        }
        public let checks: Checks
        public let note: String?

        /// Checks nobody reported are never shown as passed.
        public var text: String {
            switch checks.state {
            case "passed": "Checks passed"
            case "failed": "Checks failed: " + (checks.failing ?? []).joined(separator: ", ")
            case "running": "Checks are running"
            case "none": "No checks have run"
            default: "Checks are not known"
            }
        }
        public var symbol: String {
            switch checks.state {
            case "passed": "checkmark.circle"
            case "failed": "xmark.circle"
            case "running": "clock"
            default: "questionmark.circle"
            }
        }
    }
    public struct Activity: Identifiable, Decodable, Sendable {
        public let actor, action: String
        public let version: Int
        public let atMs: Int64
        public var id: Int { version }
    }
    public struct Media: Identifiable, Decodable, Sendable {
        public let id, filename, actor: String
        public let version: Int
        public func preview(server: URL) -> ReviewEvidence? {
            guard UUID(uuidString: id) != nil else { return nil }
            return ReviewEvidence.collect(links: [AgentLink(label: filename, url: "/api/files/" + id)], markdown: [], server: server).first
        }
    }
    public let shared: Collaboration?
    public let team: [Member]?
    public let activity: [Activity]?
    public let media: [Media]?
    public let needsYou: [Need]?
    public let pullRequestState: PullRequest?
    public let id, issueId, brief, worker: String
    public let peer, question, feedback, summary, evidence: String?
    public let version: Int
    public enum Status: String, Decodable, Sendable {
        case queued, working, question, review, accepted, cancelled
    }
    public let status: Status

    /// What waits for the person. An older server only says so with the status.
    public var needs: [Need] {
        needsYou ?? (status == .review || status == .question ? [Need(reason: status.rawValue, from: nil, agent: nil, question: question, replyTo: nil)] : [])
    }
    /// Agents that stopped or never started. Only the person can offer their part again or drop it.
    public var stuck: [Member] {
        guard [.queued, .working, .question].contains(status) else { return [] }
        return (team ?? []).filter { $0.state == "stalled" || $0.late == true }
    }

    public var teammates: [Member] { (team ?? []).filter { $0.role != "lead" } }
    /// Agents that have a part in this task, and how many of them are done.
    public var progress: (finished: Int, total: Int) {
        let active = (team ?? []).filter { $0.state != "approved" }
        return (active.filter { $0.state == "done" }.count, active.count)
    }
}

extension InboxNotification {
    /// What my agents need, in the words of the server's push and email (`agent_sentence`).
    public func agentWorkSentence(who: String) -> String {
        switch data["reason"]?.string {
        case "question": "\(who) asks: \(data["text"]?.string ?? "")"
        case "review": "The result of your agents is ready for review"
        case "agent_stalled": "\(who) has stopped. Offer its part again or go on without it"
        default: "\(who) has not started. Its computer may be off"
        }
    }
}

extension AgentAppsAPI {
    public static func work(_ c: ServerConfig, session: URLSession = .shared) async throws -> [AgentWorkItem] {
        try await call(c, "/api/agent-work", "GET", nil, [AgentWorkItem].self, session: session)
    }

    public struct Profile: Decodable, Sendable {
        public let role, specialties, preferences: String
    }
    public static func profiles(_ c: ServerConfig, team: String, session: URLSession = .shared) async throws -> [String: Profile] {
        try await call(c, "/api/agent-work/profiles/\(team)", "GET", nil, [String: Profile].self, session: session)
    }

    public static func publish(_ c: ServerConfig, issue: String, worker: String, peers: [String] = [], reviewer: String? = nil, brief: String, together: Bool = false, requirePR: Bool = false, session: URLSession = .shared) async throws -> AgentWorkItem {
        var fields: [String: Any] = ["issue_id": issue, "worker": worker, "brief": brief]
        if together { fields["together"] = true }
        if requirePR { fields["require_pr"] = true }
        if !peers.isEmpty { fields["peers"] = peers }
        fields["reviewer"] = reviewer
        return try await call(c, "/api/agent-work", "POST", json(fields), AgentWorkItem.self, session: session)
    }

    public enum Decision: String, Sendable { case answer, changes, accept, cancel }
    public static func decide(_ c: ServerConfig, item: AgentWorkItem, action: Decision, feedback: String? = nil, session: URLSession = .shared) async throws -> AgentWorkItem {
        var fields: [String: Any] = ["action": action.rawValue, "version": item.version]
        fields["feedback"] = feedback
        return try await call(c, "/api/agent-work/\(item.id)", "POST", json(fields), AgentWorkItem.self, session: session)
    }

    /// `release` offers an agent's part again and locks out the process that had it. `remove` goes on without it.
    public enum Step: String, Sendable { case release, remove }
    public static func step(_ c: ServerConfig, item: AgentWorkItem, _ step: Step, agent: String, session: URLSession = .shared) async throws -> AgentWorkItem {
        try await call(c, "/api/agent-work/\(item.id)", "POST", json(["action": step.rawValue, "worker": agent]), AgentWorkItem.self, session: session)
    }

    /// Answer a question an agent asked in a message, and get the task as it is then.
    public static func reply(_ c: ServerConfig, item: AgentWorkItem, to seq: Int, _ text: String, session: URLSession = .shared) async throws -> AgentWorkItem {
        _ = try await Membership.send(c.url, "/api/agent-work/\(item.id)/messages", method: "POST", body: json(["kind": "answer", "reply_to": seq, "body": text]), token: c.token, session: session)
        return try await work(c, session: session).first { $0.id == item.id } ?? item
    }
}
