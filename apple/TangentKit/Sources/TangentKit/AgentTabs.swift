import Foundation

// Agent chat tabs (AI-03), skills (AI-08..10), the project composer's draft (AI-59), chat search
// (AI-61) and the agent as default home (AI-14). The server side is `server/src/agent/`
// (`skills.rs`, `composer.rs`, chat search and unread in `mod.rs`).

private let decoder: JSONDecoder = {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    return d
}()

/// One open chat in the panel's toolbar. `chatId` is nil until its first message starts a chat.
public struct AgentTab: Hashable, Sendable, Identifiable {
    public var id: String
    public var chatId: String?
    public var title: String
    /// The project draft this tab shapes (the composer, AI-59).
    public var projectDraftId: String?

    public init(id: String = UUID().uuidString, chatId: String? = nil, title: String = "New chat", projectDraftId: String? = nil) {
        self.id = id; self.chatId = chatId; self.title = title; self.projectDraftId = projectDraftId
    }

    /// A fresh tab nobody has written in yet.
    public var isBlank: Bool { chatId == nil && projectDraftId == nil }

    /// The tab's label: the whole title (the tab truncates it to its width, and its tooltip
    /// shows all of it).
    public var label: String {
        let t = title.trimmingCharacters(in: .whitespacesAndNewlines)
        return t.isEmpty ? "New chat" : t
    }
}

/// How wide the panel's chat tabs are (AI-03). Tabs share the strip, but never get narrower
/// than about 12 characters of label (plus the busy or draft mark and the close button); when
/// they don't fit, the strip scrolls sideways.
public enum AgentTabLayout {
    /// Room for ~12 characters of 12 pt Inter (≈ 6.6 pt each), 16 pt of padding, a mark and the close button.
    public static let minWidth: Double = 132
    public static let maxWidth: Double = 200
    public static let spacing: Double = 2

    /// Each tab's width for `count` tabs in a strip `available` points wide.
    public static func width(available: Double, count: Int) -> Double {
        let n = Double(max(count, 1))
        return max(minWidth, min(maxWidth, (available - spacing * (n - 1)) / n))
    }

    /// Whether `count` tabs overflow the strip (it scrolls).
    public static func scrolls(available: Double, count: Int) -> Bool {
        let n = Double(max(count, 1))
        return width(available: available, count: count) * n + spacing * (n - 1) > available + 0.5
    }
}

// MARK: Slash menu keys (AI-10)

/// A key pressed in the composer while the `/` skills menu may be open.
public enum AgentSlashKey: Sendable { case up, down, returnKey, escape }

/// What the composer does with that key.
public enum AgentSlashOutcome: Equatable, Sendable {
    /// The menu used the key.
    case handled
    /// Not the menu's: the composer acts as usual (Return sends, arrows move the caret, Esc closes the panel).
    case passThrough
}

extension AgentChatState {
    /// The skills the `/` menu offers for the composer's text, or nil while it is closed.
    public var slashMenu: [AgentSkill]? {
        guard let typed = AgentSkillRules.typedCommand(draft), draft != slashDismissedDraft else { return nil }
        return Array(AgentSkillRules.suggestions(skills, typed: typed).prefix(6))
    }

    /// The highlighted row of the open menu (nil: none; it resets when the typed command changes).
    public var slashHighlighted: Int? {
        guard let list = slashMenu, let h = slashHighlight, h.draft == draft, list.indices.contains(h.index) else { return nil }
        return h.index
    }

    /// ↑/↓ move the highlight (wrapping), Return picks the highlighted skill (and sends only
    /// when nothing is highlighted), Esc closes the menu.
    public mutating func slashKey(_ key: AgentSlashKey) -> AgentSlashOutcome {
        guard let list = slashMenu else { return .passThrough }
        switch key {
        case .down, .up:
            guard !list.isEmpty else { return .passThrough }
            let n = list.count
            let next: Int = switch (slashHighlighted, key) {
            case (nil, .down): 0
            case (nil, _): n - 1
            case (let h?, .down): (h + 1) % n
            case (let h?, _): (h - 1 + n) % n
            }
            slashHighlight = SlashHighlight(draft: draft, index: next)
            return .handled
        case .returnKey:
            guard let h = slashHighlighted else { return .passThrough }
            pickSlash(list[h])
            return .handled
        case .escape:
            slashDismissedDraft = draft
            slashHighlight = nil
            return .handled
        }
    }

    /// The composer after picking `skill` from the menu: its command and a space.
    public mutating func pickSlash(_ skill: AgentSkill) {
        draft = AgentSkillRules.pick(skill)
        slashHighlight = nil
        slashDismissedDraft = nil
    }
}

public struct SlashHighlight: Hashable, Sendable {
    public var draft: String
    public var index: Int
}

// MARK: Unread after the upgrade (AI-03)

/// Chats from before unread marks existed have `last_read_id` 0 on the server, so every one with
/// an answer reads as unread. A chat whose last activity is older than the first launch of a
/// version with unread marks (`baseline`) counts as read, and is marked read on the server once.
public enum AgentUnreadBaseline {
    /// UserDefaults key for the first launch with unread marks.
    public static let defaultsKey = "agent.unreadBaseline"

    /// The stored baseline, or now (stored) on the first launch.
    public static func baseline(_ defaults: UserDefaults = .standard, now: Date = Date()) -> Date {
        if let d = defaults.object(forKey: defaultsKey) as? Date { return d }
        defaults.set(now, forKey: defaultsKey)
        return now
    }

    /// Whether `chat`'s answer counts as unread.
    public static func isUnread(_ chat: AgentChat, baseline: Date?) -> Bool {
        guard chat.unread == true else { return false }
        guard let baseline, let updated = AgentRules.parseDate(chat.updatedAt) else { return true }
        return updated >= baseline
    }

    /// Chats the server lists as unread that are older than the baseline: mark them read once.
    public static func staleUnread(_ chats: [AgentChat], baseline: Date) -> [String] {
        chats.filter { $0.unread == true && !isUnread($0, baseline: baseline) }.map(\.id)
    }
}

/// What a tab shows besides its label: an unread answer, or the agent at work in it.
public struct AgentTabFlags: Equatable, Sendable {
    public var unread: Bool
    public var busy: Bool
}

extension AgentChatState {
    /// The tab on screen, if any.
    public var currentTab: AgentTab? { tabs.indices.contains(activeTab) ? tabs[activeTab] : nil }

    /// There is always a tab to type in once the panel opens.
    public mutating func ensureTab() {
        if tabs.isEmpty { tabs = [AgentTab()]; activeTab = 0 }
        activeTab = min(max(activeTab, 0), tabs.count - 1)
    }

    /// A new chat in a tab of its own (the active tab when it is still blank).
    public mutating func newTab(projectDraftId: String? = nil, title: String = "New chat") {
        ensureTab()
        if let cur = currentTab, cur.isBlank {
            tabs[activeTab].projectDraftId = projectDraftId
            tabs[activeTab].title = title
        } else {
            tabs.append(AgentTab(title: title, projectDraftId: projectDraftId))
            activeTab = tabs.count - 1
        }
    }

    /// Show `chat` in a tab: its own tab if one is open, else the blank active tab, else a new one.
    public mutating func showChat(id: String, title: String, projectDraftId: String? = nil) {
        if let i = tabs.firstIndex(where: { $0.chatId == id }) {
            activeTab = i
            tabs[i].title = title
            if let d = projectDraftId { tabs[i].projectDraftId = d }
            return
        }
        ensureTab()
        if currentTab?.isBlank == true {
            tabs[activeTab] = AgentTab(id: tabs[activeTab].id, chatId: id, title: title, projectDraftId: projectDraftId)
        } else {
            tabs.append(AgentTab(chatId: id, title: title, projectDraftId: projectDraftId))
            activeTab = tabs.count - 1
        }
    }

    /// Reopen an unpublished project draft from history (AI-59): its tab if one is open, else
    /// the tab of its chat, else a new tab (the blank active tab when there is one). Returns the
    /// chat to load, if the draft has one.
    @discardableResult
    public mutating func showDraft(_ d: AgentProjectDraft) -> String? {
        let title = d.name.trimmingCharacters(in: .whitespaces).isEmpty ? "New project" : d.name
        if let i = tabs.firstIndex(where: { $0.projectDraftId == d.id }) {
            activeTab = i
        } else if let chat = d.chatId, let i = tabs.firstIndex(where: { $0.chatId == chat }) {
            activeTab = i
            tabs[i].projectDraftId = d.id
        } else {
            ensureTab()
            if currentTab?.isBlank == true {
                tabs[activeTab] = AgentTab(id: tabs[activeTab].id, chatId: d.chatId, title: title, projectDraftId: d.id)
            } else {
                tabs.append(AgentTab(chatId: d.chatId, title: title, projectDraftId: d.id))
                activeTab = tabs.count - 1
            }
        }
        showHistory = false
        projectDraft = d
        return tabs[activeTab].chatId
    }

    /// The active tab's first message started `id`.
    public mutating func chatStarted(id: String, title: String) {
        ensureTab()
        tabs[activeTab].chatId = id
        tabs[activeTab].title = title
    }

    /// Close tab `i`; the last one closing leaves a blank tab. Returns whether the active tab changed.
    @discardableResult
    public mutating func closeTab(_ i: Int) -> Bool {
        guard tabs.indices.contains(i) else { return false }
        let wasActive = i == activeTab
        tabs.remove(at: i)
        if tabs.isEmpty { tabs = [AgentTab()]; activeTab = 0; return true }
        if i < activeTab || activeTab >= tabs.count { activeTab -= 1 }
        activeTab = min(max(activeTab, 0), tabs.count - 1)
        return wasActive
    }

    /// Tab `i`'s flags from the chat list: unread when an answer came that its owner has not seen
    /// (never for the tab in view while the panel is open), busy while the agent works in it.
    public func flags(_ i: Int) -> AgentTabFlags {
        guard tabs.indices.contains(i), let id = tabs[i].chatId else { return AgentTabFlags(unread: false, busy: false) }
        let listed = chats.first { $0.id == id }
        let viewing = open && i == activeTab
        let busy = (i == activeTab && chat?.id == id) ? (chat?.working ?? false) : (listed?.working ?? false)
        let unread = listed.map { AgentUnreadBaseline.isUnread($0, baseline: unreadBaseline) } ?? false
        return AgentTabFlags(unread: !viewing && unread, busy: busy)
    }

    /// Keep tab titles in step with the chat list (a chat's title is its first message).
    public mutating func refreshTabTitles() {
        for i in tabs.indices {
            if let id = tabs[i].chatId, let c = chats.first(where: { $0.id == id }) {
                tabs[i].title = c.title
                if tabs[i].projectDraftId == nil { tabs[i].projectDraftId = c.projectDraftId }
            }
        }
    }
}

// MARK: Skills

public struct AgentSkill: Decodable, Sendable, Hashable, Identifiable {
    public struct Team: Decodable, Sendable, Hashable { public var id: String; public var key: String; public var name: String }
    public var id: String
    public var name: String
    public var command: String
    public var description: String
    public var instructions: String
    /// Personal, team or read-only repository skill.
    public var scope: String
    public var team: Team?
    public var ownerId: String
    public var ownerName: String?
    public var canEdit: Bool

    public init(id: String, name: String, command: String, description: String = "", instructions: String = "", scope: String = "personal", team: Team? = nil,
                ownerId: String = "", ownerName: String? = nil, canEdit: Bool = true) {
        self.id = id; self.name = name; self.command = command; self.description = description; self.instructions = instructions; self.scope = scope
        self.team = team; self.ownerId = ownerId; self.ownerName = ownerName; self.canEdit = canEdit
    }

    public var isTeam: Bool { scope == "team" }
    public var isRepository: Bool { scope == "repository" }
}

public struct AgentSkillTeam: Decodable, Sendable, Hashable { public var id: String; public var canManage: Bool }

public enum AgentSkillRules {
    /// The slash command a name makes (same rule as the server): "Weekly bug summary" → `weekly-bug-summary`.
    public static func command(for name: String) -> String {
        var out = ""
        for ch in name.trimmingCharacters(in: .whitespaces).lowercased() {
            if ch.isLetter || ch.isNumber { out.append(ch) } else if !out.isEmpty, !out.hasSuffix("-") { out.append("-") }
        }
        while out.hasSuffix("-") { out.removeLast() }
        return String(out.prefix(40)).trimmingCharacters(in: CharacterSet(charactersIn: "-"))
    }

    /// The command being typed at the start of the composer ("/rel" → "rel"), until a space.
    public static func typedCommand(_ draft: String) -> String? {
        guard draft.hasPrefix("/") else { return nil }
        let rest = draft.dropFirst()
        if rest.contains(where: \.isWhitespace) { return nil }
        return String(rest).lowercased()
    }

    /// Skills offered for `typed`: commands starting with it first, then names containing it;
    /// personal before team.
    public static func suggestions(_ skills: [AgentSkill], typed: String) -> [AgentSkill] {
        let q = typed.lowercased()
        let starts = skills.filter { q.isEmpty || $0.command.hasPrefix(q) }
        let contains = skills.filter { !q.isEmpty && !$0.command.hasPrefix(q) && ($0.command.contains(q) || $0.name.lowercased().contains(q)) }
        return (starts + contains).sorted { a, b in a.isTeam != b.isTeam ? !a.isTeam : false }
    }

    /// The composer after picking `skill`: its command and a space, ready for extra words.
    public static func pick(_ skill: AgentSkill) -> String { "/\(skill.command) " }

    /// Personal skills first, then each team's, by name (Settings and the slash menu).
    public static func sorted(_ skills: [AgentSkill]) -> [AgentSkill] {
        skills.sorted { ($0.isTeam ? 1 : 0, $0.team?.key ?? "", $0.name.lowercased()) < ($1.isTeam ? 1 : 0, $1.team?.key ?? "", $1.name.lowercased()) }
    }

    /// The message that asks the agent to save the open chat as a skill.
    public static func saveRequest(teamKey: String?) -> String {
        if let k = teamKey { return "Save this chat as a new skill shared with the \(k) team." }
        return "Save this chat as a new personal skill."
    }
}

// MARK: Project drafts (AI-59)

public struct AgentProjectDraft: Decodable, Sendable, Hashable, Identifiable {
    public struct Milestone: Codable, Sendable, Hashable { public var name: String; public var targetDate: String? }
    public var id: String
    public var chatId: String?
    public var name: String
    public var brief: String
    public var plan: String
    public var teamIds: [String]
    public var milestones: [Milestone]
    public var targetDate: String?
    public var projectId: String?
    public var updatedAt: String?

    public init(id: String, name: String = "", brief: String = "", plan: String = "", teamIds: [String] = [], milestones: [Milestone] = []) {
        self.id = id; self.name = name; self.brief = brief; self.plan = plan; self.teamIds = teamIds; self.milestones = milestones
    }

    public var published: Bool { projectId != nil }
}

public enum AgentComposerRules {
    /// The fields of `edited` that differ from `saved`, as the autosave body (nil: nothing to save).
    public static func autosaveBody(saved: AgentProjectDraft, edited: AgentProjectDraft) -> [String: Any]? {
        var b: [String: Any] = [:]
        if edited.name != saved.name { b["name"] = edited.name }
        if edited.brief != saved.brief { b["brief"] = edited.brief }
        if edited.plan != saved.plan { b["plan"] = edited.plan }
        if edited.teamIds != saved.teamIds { b["team_ids"] = edited.teamIds }
        if edited.targetDate != saved.targetDate { b["target_date"] = edited.targetDate ?? NSNull() }
        if edited.milestones != saved.milestones { b["milestones"] = edited.milestones.map { ["name": $0.name, "target_date": $0.targetDate ?? NSNull()] as [String: Any] } }
        return b.isEmpty ? nil : b
    }

    /// Publish needs a name.
    public static func canPublish(_ d: AgentProjectDraft) -> Bool { !d.name.trimmingCharacters(in: .whitespaces).isEmpty && !d.published }

    /// The line under the composer's header.
    public static func savedNote(_ d: AgentProjectDraft, pending: Bool) -> String {
        if d.published { return "Published" }
        return pending ? "Saving…" : "Draft saved"
    }
}

// MARK: Default home (AI-14)

public enum AgentHome {
    /// `user_settings.default_home` for "Tangent agent".
    public static let value = "agent"

    /// Whether a new tab opens an agent chat.
    public static func opensAgent(defaultHome: String?) -> Bool { defaultHome == value }
}

// MARK: HTTP

extension AgentAPI {
    private static func get<T: Decodable>(_ c: ServerConfig, _ path: String, _ type: T.Type, session: URLSession) async throws -> T {
        try decoder.decode(T.self, from: try await Membership.send(c.url, path, method: "GET", body: nil, token: c.token, session: session))
    }

    private static func call<T: Decodable>(_ c: ServerConfig, _ path: String, _ method: String, _ body: [String: Any], _ type: T.Type, session: URLSession) async throws -> T {
        try decoder.decode(T.self, from: try await Membership.send(c.url, path, method: method, body: json(body), token: c.token, session: session))
    }

    /// Past chats whose title or messages hold every word (AI-61).
    public static func searchChats(_ c: ServerConfig, _ query: String, session: URLSession = .shared) async throws -> [AgentChat] {
        struct R: Decodable { var chats: [AgentChat] }
        var comps = URLComponents()
        comps.queryItems = [URLQueryItem(name: "q", value: query)]
        return try await get(c, "/api/agent/chats\(comps.percentEncodedQuery.map { "?" + $0 } ?? "")", R.self, session: session).chats
    }

    /// The owner has seen the chat so far (clears its tab's unread mark).
    public static func markRead(_ c: ServerConfig, chat: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent/chats/\(chat)/read", method: "POST", body: nil, token: c.token, session: session)
    }

    public static func skills(_ c: ServerConfig, session: URLSession = .shared) async throws -> ([AgentSkill], [AgentSkillTeam]) {
        struct R: Decodable { var skills: [AgentSkill]; var teams: [AgentSkillTeam] }
        let r = try await get(c, "/api/agent/skills", R.self, session: session)
        return (r.skills, r.teams)
    }

    /// Create a skill (`team_id` shares it with a team).
    public static func createSkill(_ c: ServerConfig, _ body: [String: Any], session: URLSession = .shared) async throws -> AgentSkill {
        try await call(c, "/api/agent/skills", "POST", body, AgentSkill.self, session: session)
    }

    /// Change a skill; `team_id` moves it (NSNull: back to personal).
    public static func updateSkill(_ c: ServerConfig, id: String, _ body: [String: Any], session: URLSession = .shared) async throws -> AgentSkill {
        try await call(c, "/api/agent/skills/\(id)", "PUT", body, AgentSkill.self, session: session)
    }

    public static func deleteSkill(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent/skills/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    /// My unpublished project drafts, newest first; none from a server without the list (404, 405).
    public static func projectDrafts(_ c: ServerConfig, session: URLSession = .shared) async throws -> [AgentProjectDraft] {
        struct R: Decodable { var drafts: [AgentProjectDraft] }
        return try await orEmptyWhenMissing { try await get(c, "/api/agent/project-drafts", R.self, session: session).drafts }
    }

    /// `body`'s answer, or `[]` when the server doesn't have the route (an older server).
    public static func orEmptyWhenMissing<T>(_ body: () async throws -> [T]) async throws -> [T] {
        do { return try await body() } catch let f as Membership.Failure where f.status == 404 || f.status == 405 { return [] }
    }

    public static func projectDraft(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> AgentProjectDraft {
        try await get(c, "/api/agent/project-drafts/\(id)", AgentProjectDraft.self, session: session)
    }

    public static func createProjectDraft(_ c: ServerConfig, _ body: [String: Any], session: URLSession = .shared) async throws -> AgentProjectDraft {
        try await call(c, "/api/agent/project-drafts", "POST", body, AgentProjectDraft.self, session: session)
    }

    /// Autosave: the fields that changed.
    public static func saveProjectDraft(_ c: ServerConfig, id: String, _ body: [String: Any], session: URLSession = .shared) async throws -> AgentProjectDraft {
        try await call(c, "/api/agent/project-drafts/\(id)", "PUT", body, AgentProjectDraft.self, session: session)
    }

    /// Create the project; answers its id.
    public static func publishProjectDraft(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> String {
        struct R: Decodable { var projectId: String }
        return try await call(c, "/api/agent/project-drafts/\(id)/publish", "POST", [:], R.self, session: session).projectId
    }

    public static func deleteProjectDraft(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent/project-drafts/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }
}

// MARK: Agent skills management (AI-09)

extension Workspace {
    /// The team keeps its agent skills to team owners: `teams.skill_management` is "owners"
    /// (the old `agent_skills_owner_only` is read only when a server doesn't send it).
    @MainActor public func agentSkillsOwnerOnly(team: String) -> Bool {
        AutomationRules.teamRule(self, team: team, key: "skill_management") == "owners"
    }

    /// Whether I may create, change or delete `team`'s agent skills (same rule as the server):
    /// admins always, even outside the team; guests never; members by the team's setting.
    @MainActor public func mayManageAgentSkills(team: String) -> Bool {
        guard let me, !me.isGuest, let t = teams[team], t.isActive else { return false }
        if me.isAdmin { return true }
        guard TeamRules.isMember(self, team: team) else { return false }
        return !agentSkillsOwnerOnly(team: team) || TeamRules.manages(self, team: team)
    }
}
