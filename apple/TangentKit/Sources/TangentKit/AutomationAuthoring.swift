import Foundation

// Authoring automations (`server/src/automations/authoring.rs`): drafts from a prompt (AUTO-04),
// starter and workspace templates (AUTO-05, AUTO-08..10), duplicate and move (AUTO-07),
// published versions (AUTO-28), runs on a selection (AUTO-50), failure notifications (AUTO-27)
// and webhook secret revoking (AUTO-18). Templates and versions are read over HTTP; they never sync.

/// One setup question of a starter template, and its answers.
public struct AutomationTemplateQuestion: Decodable, Sendable, Hashable, Identifiable {
    public struct Choice: Decodable, Sendable, Hashable { public var value: String; public var label: String }
    public var key: String
    public var prompt: String
    public var choices: [Choice]
    public var id: String { key }
}

/// A built-in starter template (AUTO-05).
public struct AutomationStarter: Decodable, Sendable, Hashable, Identifiable {
    public var key: String
    public var name: String
    public var icon: String
    public var description: String
    public var available: Bool
    public var unavailableReason: String?
    public var teamOnly: Bool
    public var questions: [AutomationTemplateQuestion]
    public var id: String { key }

    /// Each question's first answer: what the server uses for anything left unanswered.
    public var defaultAnswers: [String: String] {
        Dictionary(uniqueKeysWithValues: questions.compactMap { q in q.choices.first.map { (q.key, $0.value) } })
    }
}

/// A workspace template saved from an automation (AUTO-08): its details and stored workflow.
public struct AutomationWorkspaceTemplate: Decodable, Sendable, Hashable, Identifiable {
    public struct Workflow: Decodable, Sendable, Hashable {
        public var instructions: String?
        public var description: String?
        public var triggerType: String?
        enum CodingKeys: String, CodingKey { case instructions, description, trigger }
        enum TriggerKeys: String, CodingKey { case type }
        public init(from d: Decoder) throws {
            let c = try d.container(keyedBy: CodingKeys.self)
            instructions = try c.decodeIfPresent(String.self, forKey: .instructions)
            description = try c.decodeIfPresent(String.self, forKey: .description)
            triggerType = (try? c.nestedContainer(keyedBy: TriggerKeys.self, forKey: .trigger)).flatMap { try? $0.decodeIfPresent(String.self, forKey: .type) }
        }
    }
    public var id: String
    public var name: String
    public var icon: String?
    public var description: String
    public var workflow: Workflow
    public var createdBy: String?

    /// What the card says under the name: its description, else the trigger.
    public var subtitle: String {
        if !description.isEmpty { return description }
        return workflow.triggerType.flatMap(AutomationTriggerKind.init(rawValue:))?.title ?? "No trigger"
    }
}

/// What the New automation chooser lists: workspace templates first, then the built-in ones.
public struct AutomationTemplates: Decodable, Sendable, Hashable {
    public var workspace: [AutomationWorkspaceTemplate]
    public var builtin: [AutomationStarter]
    public var canManage: Bool
    public init(workspace: [AutomationWorkspaceTemplate] = [], builtin: [AutomationStarter] = [], canManage: Bool = false) {
        self.workspace = workspace; self.builtin = builtin; self.canManage = canManage
    }
}

/// A published version of an automation (AUTO-28).
public struct AutomationVersion: Sendable, Hashable, Identifiable {
    public var number: Int
    public var name: String
    public var description: String
    public var trigger: AutomationTrigger
    public var instructions: String
    public var write: Bool
    public var accessTeams: [String]?
    public var publishedBy: String?
    public var publishedAt: Date?
    public var id: Int { number }

    public init?(_ j: JSON) {
        guard let o = j.object, let n = o["number"]?.int else { return nil }
        number = n
        name = o["name"]?.string ?? ""
        description = o["description"]?.string ?? ""
        trigger = AutomationTrigger(o["trigger"])
        instructions = o["instructions"]?.string ?? ""
        write = o["access"]?.object?["write"]?.bool ?? true
        accessTeams = o["access"]?.object?["teams"]?.array?.compactMap(\.string)
        publishedBy = o["published_by"]?.string
        publishedAt = Dates.parse(o["published_at"]?.string)
    }

    /// The current version: the latest published one (the server numbers them in order). Two
    /// versions can have the same content (a restore republishes an older one); only the newest
    /// is current.
    public static func current(in versions: [AutomationVersion]) -> Int? { versions.map(\.number).max() }

    /// Whether this version is what the automation does now.
    public func matches(_ a: AutomationRecord) -> Bool {
        name == a.name && description == a.description && trigger == a.trigger && instructions == a.instructions && write == a.write && accessTeams == a.accessTeams
    }
}

@MainActor public enum AutomationAuthoringRules {
    /// Webhook and pull request automations can't be saved as templates (AUTO-08).
    public static func templateEligible(_ a: AutomationRecord) -> Bool {
        a.deletedAt == nil && a.trigger.kind != .webhook && a.trigger.kind != .pullRequest
    }

    /// Whether I may create, edit and delete shared templates (AUTO-10).
    public static func mayManageTemplates(_ ws: Workspace, permissions: MemberAdminAPI.Permissions?) -> Bool {
        MemberRules.may("manage_automation_templates", me: ws.me, permissions: permissions)
    }

    /// The places an automation can move to (AUTO-07): the workspace and teams I may manage
    /// automations in, other than where it is; triage stays in teams and initiative or release
    /// events stay in the workspace.
    public static func moveTargets(_ ws: Workspace, automation a: AutomationRecord, places: [AutomationPlace]) -> [AutomationPlace] {
        places.filter { p in
            guard p.teamId != a.teamId else { return false }
            if a.trigger.kind == .triage, p.teamId == nil { return false }
            if a.trigger.kind == .event, AutomationTrigger.workspaceEntities.contains(a.trigger.entity), p.teamId != nil { return false }
            return true
        }
    }

    /// Automations the command menu offers to run on these issues (AUTO-50): switched on,
    /// published, mine to run, with an issue or schedule trigger, and (for a team automation) every
    /// issue in its team.
    public static func runnableOnSelection(_ ws: Workspace, issueIds: [String], permissions: MemberAdminAPI.Permissions?) -> [AutomationRecord] {
        guard !issueIds.isEmpty, issueIds.count <= maxSelection else { return [] }
        let teams = Set(issueIds.compactMap { ws.issues[$0]?.teamId })
        return ws.automations.filter { a in
            guard a.deletedAt == nil, !a.draft, a.enabled, a.trigger.runsOnDemand else { return false }
            switch a.trigger.kind {
            case .event?: guard a.trigger.entity == "issues" else { return false }
            case .triage?, .schedule?: break
            default: return false
            }
            if let t = a.teamId, teams != [t] { return false }
            return AutomationRules.mayManage(ws, team: a.teamId, permissions: permissions)
        }
        .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Issues one run on a selection may take (the server's `MAX_SELECTION`, AUTO-50).
    nonisolated public static let maxSelection = 50

    /// What a move to another team or the workspace says once the server has answered.
    public enum MoveOutcome: Equatable, Sendable {
        case moved(String), refused(String), waiting(String)
    }

    /// `pending`: the change is still in the outbox; `error`: the server's refusal, if any.
    nonisolated public static func moveOutcome(pending: Bool, error: String?, place: String) -> MoveOutcome {
        if let error { return .refused("Couldn't move to \(place): \(error)") }
        if pending { return .waiting("Moving to \(place) once the server is reachable.") }
        return .moved("Moved to \(place).")
    }

    /// The command menu's title for running `a` on `count` issues.
    public static func selectionTitle(_ a: AutomationRecord, count: Int) -> String {
        "Run automation “\(a.name)” on \(count == 1 ? "1 issue" : "\(count) issues")"
    }
}

extension InboxNotification {
    /// "Daily digest failed: The prompt is too long." (AUTO-27).
    public var automationFailedSentence: String {
        let name = data["automation_name"]?.string ?? "An automation"
        let why = data["error"]?.string.flatMap { $0.isEmpty ? nil : $0 } ?? "no details"
        return "“\(name)” failed: \(why)"
    }
}

// MARK: HTTP

public enum AutomationAuthoringAPI {
    private static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    private static func json(_ body: [String: Any]) -> Data { AutomationsAPI.json(body) }

    private static func send(_ c: ServerConfig, _ path: String, _ method: String, _ body: [String: Any]? = nil, session: URLSession) async throws -> Data {
        try await Membership.send(c.url, path, method: method, body: body.map(json), token: c.token, session: session)
    }

    private static func object(_ data: Data) -> JSON { (try? JSONDecoder().decode(JSON.self, from: data)) ?? .null }

    /// A draft from a plain-language request (AUTO-04): its id, and why the proposed trigger was
    /// left out, if it was.
    public static func draft(_ c: ServerConfig, prompt: String, teamId: String?, session: URLSession = .shared) async throws -> (id: String, triggerNote: String?) {
        let o = object(try await send(c, "/api/automations/draft", "POST", ["prompt": prompt, "team_id": teamId as Any? ?? NSNull()], session: session))
        return (o.object?["automation"]?.object?["id"]?.string ?? "", o.object?["trigger_note"]?.string)
    }

    public static func templates(_ c: ServerConfig, session: URLSession = .shared) async throws -> AutomationTemplates {
        try decoder.decode(AutomationTemplates.self, from: try await send(c, "/api/automations/templates", "GET", session: session))
    }

    /// A new draft from a starter (its key) or a workspace template (its id); returns its id.
    public static func fromTemplate(_ c: ServerConfig, template: String, teamId: String?, answers: [String: String] = [:], session: URLSession = .shared) async throws -> String {
        let o = object(try await send(c, "/api/automations/from-template", "POST", ["template": template, "team_id": teamId as Any? ?? NSNull(), "answers": answers], session: session))
        return o.object?["automation"]?.object?["id"]?.string ?? ""
    }

    public static func saveAsTemplate(_ c: ServerConfig, automation: String, name: String, icon: String, description: String, session: URLSession = .shared) async throws -> AutomationWorkspaceTemplate {
        try decoder.decode(AutomationWorkspaceTemplate.self, from: try await send(c, "/api/automations/\(automation)/save-as-template", "POST", ["name": name, "icon": icon, "description": description], session: session))
    }

    /// Edit details: name, icon and description only (AUTO-09).
    public static func editTemplate(_ c: ServerConfig, id: String, name: String, icon: String, description: String, session: URLSession = .shared) async throws -> AutomationWorkspaceTemplate {
        try decoder.decode(AutomationWorkspaceTemplate.self, from: try await send(c, "/api/automation-templates/\(id)", "PATCH", ["name": name, "icon": icon, "description": description], session: session))
    }

    public static func deleteTemplate(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await send(c, "/api/automation-templates/\(id)", "DELETE", session: session)
    }

    /// A draft copy in the same place (AUTO-07); returns its id.
    public static func duplicate(_ c: ServerConfig, automation: String, session: URLSession = .shared) async throws -> String {
        object(try await send(c, "/api/automations/\(automation)/duplicate", "POST", [:], session: session)).object?["id"]?.string ?? ""
    }

    /// Published versions, newest first (AUTO-28).
    public static func versions(_ c: ServerConfig, automation: String, session: URLSession = .shared) async throws -> [AutomationVersion] {
        object(try await send(c, "/api/automations/\(automation)/versions", "GET", session: session)).object?["versions"]?.array?.compactMap(AutomationVersion.init) ?? []
    }

    /// One run per issue (AUTO-50); returns the runs' ids.
    public static func runOnSelection(_ c: ServerConfig, automation: String, issues: [String], session: URLSession = .shared) async throws -> [String] {
        let o = object(try await send(c, "/api/automations/\(automation)/run", "POST", ["targets": issues], session: session))
        return o.object?["runs"]?.array?.compactMap { $0.object?["id"]?.string } ?? []
    }

    /// Revoke the webhook secret: nothing authenticates until Rotate makes a new one (AUTO-18).
    public static func revokeSecret(_ c: ServerConfig, automation: String, session: URLSession = .shared) async throws -> AutomationWebhook {
        try decoder.decode(AutomationWebhook.self, from: try await send(c, "/api/automations/\(automation)/webhook/secret", "DELETE", session: session))
    }
}
