import Foundation

// Automation access controls and capabilities (AUTO-34..42, AUTO-49), in the server's shape
// (`server/src/automations/capabilities.rs`). The server enforces every rule where a run acts;
// these rules decide what the editor offers and says.

/// Who may edit one automation (AUTO-34).
public enum AutomationEditors: String, CaseIterable, Sendable {
    case everyone, admins, owner
    public var title: String {
        switch self {
        case .everyone: "Everyone who manages automations here"
        case .admins: "Admins and team owners"
        case .owner: "Only the owner"
        }
    }
}

/// How hard a run thinks (AUTO-36).
public enum AutomationReasoning: String, CaseIterable, Sendable {
    case auto, low, medium, high
    public var title: String { rawValue.capitalized }
    public var detail: String {
        switch self {
        case .auto: "The model decides how much to think (its own default)"
        case .low: "Fastest and cheapest, for simple tasks"
        case .medium: "Balances speed and depth"
        case .high: "Most thorough, for complex work; costs more"
        }
    }
}

/// What a run may do with code (AUTO-38).
public enum AutomationCodeAccess: String, CaseIterable, Sendable {
    case none, read, write
    public var title: String {
        switch self {
        case .none: "No code access"
        case .read: "Read only"
        case .write: "Read & write"
        }
    }
    public var detail: String {
        switch self {
        case .none: "Runs can't look at repositories"
        case .read: "Read files and pull request diffs"
        case .write: "Read code and delegate changes to an installed coding agent"
        }
    }
}

/// An automation's capabilities, defaults filled in.
public struct AutomationCapabilities: Equatable, Sendable, Hashable {
    public var reasoning: AutomationReasoning
    public var web: Bool
    public var code: AutomationCodeAccess {
        didSet { if code == .none { codingRepo = nil } }
    }
    public var codingRepo: String?
    public var syncedThreads: Bool
    public var sources: [String]
    public var outsideTrigger: Bool
    public var admin: Bool
    /// MCP connectors the runs may call with the owner's account (AUTO-23 to AUTO-25).
    public var connectors: [AutomationConnector]
    /// The Slack workspace the Slack connector uses (AUTO-21), if attached.
    public var slack: String?

    public init(reasoning: AutomationReasoning = .auto, web: Bool = false, code: AutomationCodeAccess = .none, syncedThreads: Bool = false,
                sources: [String] = [], outsideTrigger: Bool = true, admin: Bool = false, connectors: [AutomationConnector] = [], slack: String? = nil, codingRepo: String? = nil) {
        self.reasoning = reasoning; self.web = web; self.code = code; self.syncedThreads = syncedThreads
        self.sources = sources; self.outsideTrigger = outsideTrigger; self.admin = admin; self.connectors = connectors; self.slack = slack
        self.codingRepo = code == .none ? nil : codingRepo
    }

    public init(_ j: JSON?) {
        let o = j?.object ?? [:]
        self.init(reasoning: o["reasoning"]?.string.flatMap(AutomationReasoning.init(rawValue:)) ?? .auto,
                  web: o["web"]?.bool ?? false,
                  code: o["code"]?.string.flatMap(AutomationCodeAccess.init(rawValue:)) ?? .none,
                  syncedThreads: o["synced_threads"]?.bool ?? false,
                  sources: o["sources"]?.array?.compactMap(\.string) ?? [],
                  outsideTrigger: o["outside_trigger"]?.bool ?? true,
                  admin: o["admin"]?.bool ?? false,
                  connectors: o["connectors"]?.array?.compactMap(AutomationConnector.init) ?? [],
                  slack: o["slack"]?.string, codingRepo: o["coding_repo"]?.string)
    }

    /// These capabilities with what the server adds when saving taken from `saved`: a Slack
    /// trigger brings the Slack connector of its workspace (AUTO-21). An editor compares the
    /// result with the saved capabilities, so a saved Slack automation doesn't look changed.
    public func absorbing(_ saved: AutomationCapabilities, trigger: AutomationTrigger) -> AutomationCapabilities {
        var c = self
        if c.slack == nil, trigger.kind == .slack, !trigger.slackWorkspace.isEmpty, saved.slack == trigger.slackWorkspace {
            c.slack = saved.slack
        }
        return c
    }

    public var json: JSON {
        ["reasoning": .string(reasoning.rawValue), "web": .bool(web), "code": .string(code.rawValue), "coding_repo": codingRepo.map(JSON.string) ?? .null, "synced_threads": .bool(syncedThreads),
         "sources": .array(sources.map(JSON.string)), "outside_trigger": .bool(outsideTrigger), "admin": .bool(admin),
         "connectors": .array(connectors.map(\.json)), "slack": slack.map(JSON.string) ?? .null]
    }
}

/// One external origin Settings › Automations can trust (AUTO-41).
public struct AutomationSource: Decodable, Sendable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public init(id: String, name: String) { self.id = id; self.name = name }
}

@MainActor public enum AutomationAccessRules {
    public static let webWarning = "Pages it reads, and anything it puts in a URL, go to outside sites. Workspace content can leave Tangent this way, so keep it off for automations that handle sensitive work."
    public static let syncedWarning = "Some synced threads are visible outside the workspace, such as a Slack channel with guests."
    public static let outsideDetail = "Off: a run changes only the item that started it. Doesn't apply to scheduled or webhook runs."
    public static let adminDetail = "Lets runs list suspended people and reactivate them. Only admins turn this on, and runs keep it only while the owner is an admin."

    /// Why I may not edit `a` under its own "Who can edit" setting, if I may not (mirrors the
    /// server's `editors_refusal`).
    public static func editRefusal(_ ws: Workspace, automation a: AutomationRecord) -> String? {
        _ = ws.revision
        guard let me = ws.me else { return "Only signed-in people can edit automations." }
        switch a.editors {
        case .everyone: return nil
        case .admins:
            if me.isAdmin { return nil }
            if let t = a.teamId, ws.membership(team: t, user: me.id)?.isOwner == true { return nil }
            return a.teamId == nil ? "Only workspace admins can edit this automation." : "Only workspace admins and this team's owners can edit this automation."
        case .owner:
            if a.ownerId == me.id { return nil }
            let ownerActive = a.ownerId.flatMap { ws.users[$0]?.active } ?? false
            if me.isAdmin && !ownerActive { return nil }
            return "Only this automation's owner can edit it."
        }
    }

    /// Whether I may change `a`: I manage automations in its place and its own setting lets me.
    public static func mayEdit(_ ws: Workspace, automation a: AutomationRecord, permissions: MemberAdminAPI.Permissions?) -> Bool {
        AutomationRules.mayManage(ws, team: a.teamId, permissions: permissions) && editRefusal(ws, automation: a) == nil
    }

    /// The teams a run reaches by default (`access.teams` null), as the server resolves it
    /// (`capabilities::team_scope`): every public team for a workspace or public-team automation,
    /// else its private team and the sub-teams below it that aren't kept private (restricted
    /// ones), stopping at a private one.
    public static func defaultTeams(_ ws: Workspace, teamId: String?) -> [String] {
        _ = ws.revision
        if let t = teamId, ws.teams[t]?.isPrivate == true {
            var out = [t], queue = [t]
            while let next = queue.popLast() {
                for c in ws.teams.values where c.parentTeamId == next && c.deletedAt == nil && (!c.isPrivate || c.subteamAccess == "restricted") && !out.contains(c.id) {
                    out.append(c.id)
                    queue.append(c.id)
                }
            }
            return [t] + out.dropFirst().sorted()
        }
        return ws.teams.values.filter { !$0.isPrivate && $0.isActive }.map(\.id).sorted()
    }

    /// The default's title in the Team access picker.
    public static func defaultTitle(_ ws: Workspace, teamId: String?) -> String {
        if let t = teamId, let team = ws.teams[t], team.isPrivate {
            return defaultTeams(ws, teamId: t).count > 1 ? "\(team.name) and its sub-teams (private team)" : "\(team.name) only (private team)"
        }
        return "All public teams"
    }

    /// The teams the editor may pick: the ones I see.
    public static func pickable(_ ws: Workspace) -> [Team] {
        ws.allTeamsSorted.filter { $0.deletedAt == nil }
    }

    /// Why a code level can't be chosen yet.
    public static func codeProblem(_ settings: AutomationSettings, _ code: AutomationCodeAccess) -> String? {
        code != .none && (settings.codeRepos ?? settings.prRepos).isEmpty ? "An admin must choose the repositories automations may access first (Settings › Automations)." : nil
    }

    /// Workspace administration can be switched only by admins.
    public static func mayGrantAdmin(_ ws: Workspace) -> Bool { ws.me?.isAdmin == true }

    /// The sources the automation may enable: the ones the workspace trusts.
    public static func sourceChoices(_ settings: AutomationSettings) -> [AutomationSource] {
        let trusted = Set(settings.trustedSources ?? [])
        return (settings.externalSources ?? []).filter { trusted.contains($0.id) }
    }

    /// One line per capability, for the editor's summary and the automation readout.
    public static func summary(_ c: AutomationCapabilities) -> [String] {
        ["Reasoning \(c.reasoning.title)", "Web \(c.web ? "on" : "off")", "Code \(c.code.title)" + (c.codingRepo.map { " · \($0)" } ?? ""), "Synced threads \(c.syncedThreads ? "on" : "off")",
         "Sources \(c.sources.isEmpty ? "none" : c.sources.joined(separator: ","))", "Outside trigger \(c.outsideTrigger ? "on" : "off")", "Admin \(c.admin ? "on" : "off")"]
    }
}
