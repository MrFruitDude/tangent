import Foundation

// MARK: - Registry

/// Where a shortcut applies. The help panel groups by section; the context says when it works.
public enum ShortcutSection: String, CaseIterable, Sendable {
    case general = "General"
    case navigation = "Go to"
    case open = "Open"
    case list = "Lists and selection"
    case issue = "Issue properties"
    case relations = "Relations and sub-issues"
    case view = "View options"
    case triage = "Triage"
    case inbox = "Inbox"
    case board = "Board"
    case composer = "New issue"
}

/// What a two-key sequence does (G then …, O then …, M then …).
public enum ChordAction: String, CaseIterable, Sendable {
    // G: go to a page.
    case goInbox, goMyIssues, goTriage, goActive, goBacklog, goAllIssues, goBoard
    case goCurrentCycle, goUpcomingCycle, goCycles, goProjects, goViews, goArchive, goSettings, goDrafts
    /// G then Q: the customers list; O then Q: a customer's page (Customers.swift).
    case goCustomers, openCustomer
    /// G then R: Reviews; O then R: a pull request in my reviews (Reviews.swift).
    case goReviews, openReview
    // O: open a quick picker.
    case openRecent, openFavorite, openProject, openTeam, openUser, openLabel, openView
    /// O then W: switch to another workspace (server account) without signing in again.
    case openWorkspace
    // M: mark the issue's relation to another one.
    case markBlockedBy, markBlocking, markRelated, markDuplicate
    /// W then O: the issue's coding tools (ISS-39, AIAgents.swift).
    case workOnIssue
}

/// One keyboard shortcut. `keys` are what the help panel shows, one cap each ("G", "I" for a
/// sequence; "⌘", "K" for a combination). Chords also carry their two keys and action, which is
/// where `ChordParser` gets its table: the registry is the single source for both.
public struct Shortcut: Identifiable, Sendable, Hashable {
    public let id: String
    public let title: String
    public let section: ShortcutSection
    public let keys: [String]
    /// Two-key sequence (lowercased characters), for chords only.
    public let chord: [String]?
    public let action: ChordAction?

    init(_ id: String, _ title: String, _ section: ShortcutSection, _ keys: [String]) {
        self.id = id; self.title = title; self.section = section; self.keys = keys; self.chord = nil; self.action = nil
    }

    init(_ action: ChordAction, _ title: String, _ section: ShortcutSection, _ first: String, _ second: String) {
        self.id = action.rawValue; self.title = title; self.section = section
        self.keys = [first.uppercased(), second.uppercased()]
        self.chord = [first, second]; self.action = action
    }

    /// The keys as one label, for menus: "G I", "⌘K", "⇧D".
    public var label: String {
        if chord != nil { return keys.joined(separator: " ") }
        return keys.joined()
    }

    /// True when `query` matches the title, the section or the keys (help panel search).
    public func matches(_ query: String) -> Bool {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        if q.isEmpty { return true }
        return title.lowercased().contains(q) || section.rawValue.lowercased().contains(q)
            || label.lowercased() == q || keys.joined(separator: " ").lowercased() == q
    }
}

/// Every shortcut Tangent has. Features add their hotkeys here; the help panel, the shortcut
/// reference, the command menu's hints and the chord parser all read this one list.
public enum Shortcuts {
    public static let all: [Shortcut] = [
        // General
        Shortcut("palette", "Open command menu", .general, ["⌘", "K"]),
        Shortcut("help", "Open help", .general, ["?"]),
        Shortcut("shortcuts", "Show keyboard shortcuts", .general, ["⌘", "/"]),
        Shortcut("search", "Search", .general, ["/"]),
        Shortcut("create", "Create issue", .general, ["C"]),
        Shortcut("create-template", "Create issue from template", .composer, ["⌥", "C"]),
        Shortcut("back", "Go back", .general, ["⌘", "["]),
        Shortcut("forward", "Go forward", .general, ["⌘", "]"]),
        Shortcut("new-tab", "New tab", .general, ["⌘", "T"]),
        Shortcut("close-tab", "Close tab", .general, ["⌘", "W"]),
        Shortcut("favorite", "Add to or remove from favorites", .general, ["⌥", "F"]),
        Shortcut("settings", "Open settings", .general, ["⌘", ","]),
        // Go to
        Shortcut(.goInbox, "Go to inbox", .navigation, "g", "i"),
        Shortcut(.goMyIssues, "Go to my issues", .navigation, "g", "m"),
        Shortcut(.goTriage, "Go to triage", .navigation, "g", "t"),
        Shortcut(.goActive, "Go to active issues", .navigation, "g", "a"),
        Shortcut(.goBacklog, "Go to backlog", .navigation, "g", "b"),
        Shortcut(.goAllIssues, "Go to all issues", .navigation, "g", "e"),
        Shortcut(.goBoard, "Go to the team board", .navigation, "g", "o"),
        Shortcut(.goCurrentCycle, "Go to current cycle", .navigation, "g", "c"),
        Shortcut(.goUpcomingCycle, "Go to upcoming cycle", .navigation, "g", "n"),
        Shortcut(.goCycles, "Go to cycles", .navigation, "g", "y"),
        Shortcut(.goProjects, "Go to projects", .navigation, "g", "p"),
        Shortcut(.goViews, "Go to views", .navigation, "g", "v"),
        Shortcut(.goArchive, "Go to archive", .navigation, "g", "x"),
        Shortcut(.goSettings, "Go to preferences", .navigation, "g", "s"),
        Shortcut(.goDrafts, "Go to drafts", .navigation, "g", "d"),
        Shortcut(.goCustomers, "Go to customers", .navigation, "g", "q"),
        Shortcut(.goReviews, "Go to reviews", .navigation, "g", "r"),
        // Open pickers
        Shortcut(.openRecent, "Open recent issue", .open, "o", "i"),
        Shortcut(.openFavorite, "Open favorite", .open, "o", "f"),
        Shortcut(.openProject, "Open project", .open, "o", "p"),
        Shortcut(.openTeam, "Open team", .open, "o", "t"),
        Shortcut(.openUser, "Open person", .open, "o", "u"),
        Shortcut(.openLabel, "Open label", .open, "o", "l"),
        Shortcut(.openView, "Open view", .open, "o", "v"),
        Shortcut(.openWorkspace, "Switch workspace", .open, "o", "w"),
        Shortcut(.openCustomer, "Open customer", .open, "o", "q"),
        Shortcut(.openReview, "Open pull request", .open, "o", "r"),
        // Lists and selection
        Shortcut("down", "Next issue", .list, ["J"]),
        Shortcut("up", "Previous issue", .list, ["K"]),
        Shortcut("open", "Open focused issue", .list, ["↩"]),
        Shortcut("close", "Close, go back, clear selection", .list, ["Esc"]),
        Shortcut("select", "Select issue", .list, ["X"]),
        Shortcut("select-all", "Select all", .list, ["⌘", "A"]),
        Shortcut("extend", "Extend selection", .list, ["⇧", "↑↓"]),
        Shortcut("peek", "Peek at issue", .list, ["Space"]),
        Shortcut("find", "Find in view", .list, ["⌘", "F"]),
        Shortcut("reorder", "Move issue up or down", .list, ["⌥", "↑↓"]),
        // Issue properties
        Shortcut("status", "Change status", .issue, ["S"]),
        Shortcut("priority", "Set priority", .issue, ["P"]),
        Shortcut("assignee", "Assign to", .issue, ["A"]),
        Shortcut("assign-me", "Assign to me", .issue, ["I"]),
        Shortcut("labels", "Add labels", .issue, ["L"]),
        Shortcut("estimate", "Set estimate", .issue, ["E"]),
        Shortcut("due-date", "Set due date", .issue, ["⇧", "D"]),
        Shortcut("project", "Move to project", .issue, ["⇧", "P"]),
        Shortcut("cycle", "Move to cycle", .issue, ["⇧", "C"]),
        Shortcut("milestone", "Move to milestone", .issue, ["⇧", "M"]),
        Shortcut("subscribe", "Subscribe or unsubscribe", .issue, ["⇧", "S"]),
        Shortcut("copy-id", "Copy issue ID", .issue, ["⌘", "."]),
        Shortcut("copy-branch", "Copy git branch name", .issue, ["⌘", "⇧", "."]),
        Shortcut(.workOnIssue, "Work on issue: open in a coding tool", .issue, "w", "o"),
        Shortcut("last-coding-tool", "Open in last coding tool", .issue, ["⌘", "⌥", "."]),
        Shortcut("customer-request", "Add customer request", .issue, ["⌃", "R"]),
        // Relations and sub-issues
        Shortcut(.markBlockedBy, "Mark as blocked by", .relations, "m", "b"),
        Shortcut(.markBlocking, "Mark as blocking", .relations, "m", "x"),
        Shortcut(.markRelated, "Relate to", .relations, "m", "r"),
        Shortcut(.markDuplicate, "Mark as duplicate of", .relations, "m", "d"),
        Shortcut("parent", "Set parent issue", .relations, ["⌘", "⇧", "P"]),
        Shortcut("sub-issue", "Add sub-issue", .relations, ["⌘", "⇧", "O"]),
        // View options
        Shortcut("layout", "Toggle list and board", .view, ["⌘", "B"]),
        Shortcut("filter", "Filter", .view, ["F"]),
        Shortcut("display", "Display options", .view, ["⇧", "V"]),
        Shortcut("details", "Toggle details sidebar", .view, ["⌘", "I"]),
        // Insights beside a custom view, a team's or project's issues or a cycle (InsightsPanel.swift).
        Shortcut("insights", "Show insights", .view, ["⌘", "⇧", "I"]),
        // Triage
        Shortcut("triage-accept", "Accept", .triage, ["1"]),
        Shortcut("triage-decline", "Decline", .triage, ["2"]),
        Shortcut("triage-merge", "Mark as duplicate and merge", .triage, ["3"]),
        Shortcut("triage-snooze", "Snooze", .triage, ["H"]),
        // Inbox
        Shortcut("inbox-read", "Mark read or unread", .inbox, ["U"]),
        Shortcut("inbox-all-read", "Mark all read", .inbox, ["⌥", "U"]),
        Shortcut("inbox-snooze", "Snooze notification", .inbox, ["H"]),
        Shortcut("inbox-delete", "Delete notification", .inbox, ["⌫"]),
        Shortcut("inbox-delete-read", "Delete all read", .inbox, ["⇧", "⌫"]),
        Shortcut("inbox-filter", "Filter inbox", .inbox, ["⌘", "F"]),
        // Board
        Shortcut("board-columns", "Move between columns", .board, ["←→"]),
        Shortcut("board-lanes", "Collapse or expand swimlanes", .board, ["T"]),
        // New issue
        Shortcut("composer-create", "Create the issue", .composer, ["⌘", "↩"]),
        Shortcut("composer-draft", "Save as draft", .composer, ["⌘", "S"]),
    ]

    private static let byId: [String: Shortcut] = Dictionary(all.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })

    public static func shortcut(_ id: String) -> Shortcut? { byId[id] }

    /// The label for a registered id ("⇧D"), for command menu hints. Nil if not registered.
    public static func label(_ id: String) -> String? { byId[id]?.label }

    public static func chord(_ action: ChordAction) -> Shortcut? { byId[action.rawValue] }

    /// Keys that start a sequence.
    public static let chordPrefixes: Set<String> = Set(all.compactMap { $0.chord?.first })

    /// Shortcuts by section, in section order, filtered by `query`.
    public static func sections(matching query: String = "") -> [(ShortcutSection, [Shortcut])] {
        ShortcutSection.allCases.compactMap { s in
            let list = all.filter { $0.section == s && $0.matches(query) }
            return list.isEmpty ? nil : (s, list)
        }
    }
}

// MARK: - Chords

/// The two-key sequence state machine behind G, O and M: a prefix key waits up to `timeout` for
/// the second key. A second key that is not part of a sequence ends it and is swallowed, so a
/// stray "g x" never edits an issue.
public struct ChordParser: Sendable {
    public enum Result: Equatable, Sendable {
        /// Not a chord key; handle it normally.
        case none
        /// A prefix key: wait for the second one.
        case pending(String)
        case action(ChordAction)
        /// A prefix then an unknown key: the sequence ends, nothing happens.
        case cancelled
    }

    public static let timeout: TimeInterval = 1.5
    public private(set) var prefix: String?
    public private(set) var startedAt: Date?
    private let table: [String: [String: ChordAction]]

    public init(_ shortcuts: [Shortcut] = Shortcuts.all) {
        var t: [String: [String: ChordAction]] = [:]
        for s in shortcuts {
            guard let c = s.chord, c.count == 2, let a = s.action else { continue }
            t[c[0], default: [:]][c[1]] = a
        }
        table = t
    }

    public var isPending: Bool { prefix != nil }

    /// True while a prefix waits and has not timed out at `now`.
    public func waiting(at now: Date) -> Bool {
        guard prefix != nil, let s = startedAt else { return false }
        return now.timeIntervalSince(s) < Self.timeout
    }

    /// `allowedPrefixes`: which sequences may start now (M needs one target issue, say).
    public mutating func feed(_ key: String, at now: Date = Date(), allowedPrefixes: Set<String>? = nil) -> Result {
        let k = key.lowercased()
        if let p = prefix {
            let fresh = waiting(at: now)
            prefix = nil; startedAt = nil
            if fresh {
                if let a = table[p]?[k] { return .action(a) }
                return .cancelled
            }
        }
        if table[k] != nil, allowedPrefixes?.contains(k) ?? true {
            prefix = k; startedAt = now
            return .pending(k)
        }
        return .none
    }

    public mutating func reset() { prefix = nil; startedAt = nil }
}

// MARK: - Command menu scopes

/// Typing a letter and a space in the command menu narrows it to one kind of thing.
public enum PaletteScope: String, CaseIterable, Sendable {
    case issues, projects, users, teams, labels, favorites, documents
    /// Not typed: the "Create issue from template" picker (⌥C).
    case templates
    /// Not typed: the customer picker (O then Q, Customers.swift).
    case customers
    /// Not typed: the pull request picker (O then R, Reviews.swift).
    case reviews
    /// Not typed: a pull request's files and the symbols its diff touches (⌘P, ⇧⌘E; DiffModel.swift).
    case diffFiles, diffSymbols
    /// Not typed: the sections of a pull request's Guide (⌥⌘G, REV-37).
    case guideSections
    /// Not typed: the issue's coding tools (W then O, ISS-39).
    case workOnIssue

    /// The letter that selects it, followed by a space.
    public var prefix: Character? {
        switch self {
        case .issues: "i"
        case .projects: "p"
        case .users: "u"
        case .teams: "t"
        case .labels: "l"
        case .favorites: "f"
        case .documents: "d"
        case .templates, .customers, .reviews, .diffFiles, .diffSymbols, .guideSections, .workOnIssue: nil
        }
    }

    public var title: String {
        switch self {
        case .issues: "Issues"
        case .projects: "Projects"
        case .users: "People"
        case .teams: "Teams"
        case .labels: "Labels"
        case .favorites: "Favorites"
        case .documents: "Documents"
        case .templates: "Templates"
        case .customers: "Customers"
        case .reviews: "Pull requests"
        case .diffFiles: "Files"
        case .diffSymbols: "Symbols"
        case .guideSections: "Guide sections"
        case .workOnIssue: "Work on issue"
        }
    }

    public var placeholder: String {
        switch self {
        case .issues: "Search issues…"
        case .projects: "Search projects…"
        case .users: "Search people…"
        case .teams: "Search teams…"
        case .labels: "Search labels…"
        case .favorites: "Search favorites…"
        case .documents: "Search documents…"
        case .templates: "Create issue from template…"
        case .customers: "Search customers…"
        case .reviews: "Search pull requests…"
        case .diffFiles: "Go to file…"
        case .diffSymbols: "Go to symbol…"
        case .guideSections: "Go to guide section…"
        case .workOnIssue: "Open in coding tool…"
        }
    }

    /// "p sync" → (.projects, "sync"). Only a single letter then a space counts, so "pa" or
    /// "p" alone stay ordinary command searches.
    public static func parse(_ query: String) -> (PaletteScope, String)? {
        let chars = Array(query)
        guard chars.count >= 2, chars[1] == " " else { return nil }
        let letter = Character(chars[0].lowercased())
        guard let scope = allCases.first(where: { $0.prefix == letter }) else { return nil }
        return (scope, String(chars.dropFirst(2)).trimmingCharacters(in: .whitespaces))
    }

    /// The scope an O-picker opens.
    public static func of(_ action: ChordAction) -> PaletteScope? {
        switch action {
        case .openFavorite: .favorites
        case .openProject: .projects
        case .openTeam: .teams
        case .openUser: .users
        case .openLabel: .labels
        case .openCustomer: .customers
        case .openReview: .reviews
        default: nil
        }
    }
}

// MARK: - Favorite pages

/// A favorite of a built-in page (`kind` "page"): a workspace page by name, or one of a team's
/// pages as `team:<team id>:<page>`.
public enum FavoritePage: Equatable, Sendable {
    case workspace(String)
    case team(String, TeamPage)

    public enum TeamPage: String, CaseIterable, Sendable {
        case all, active, backlog, board
        case currentCycle = "cycle-current"
        case upcomingCycle = "cycle-upcoming"

        public var title: String {
            switch self {
            case .all: "All issues"
            case .active: "Active issues"
            case .backlog: "Backlog"
            case .board: "Board"
            case .currentCycle: "Current cycle"
            case .upcomingCycle: "Upcoming cycle"
            }
        }
    }

    public init?(targetId: String) {
        guard targetId.hasPrefix("team:") else { self = .workspace(targetId); return }
        let rest = targetId.dropFirst("team:".count)
        guard let colon = rest.lastIndex(of: ":"), let page = TeamPage(rawValue: String(rest[rest.index(after: colon)...])) else { return nil }
        self = .team(String(rest[..<colon]), page)
    }

    public var targetId: String {
        switch self {
        case .workspace(let name): name
        case .team(let id, let page): "team:\(id):\(page.rawValue)"
        }
    }
}

// MARK: - Default home

/// The workspace's default home and welcome message (`/api/workspace/home`).
public struct WorkspaceHome: Decodable, Sendable, Equatable {
    public struct Welcome: Decodable, Sendable, Equatable {
        public var message: String?
        public var home: String?
    }
    public var defaultHome: String?
    public var welcomeMessage: String?
    public var editable: Bool
    public var welcome: Welcome?
    enum CodingKeys: String, CodingKey { case defaultHome = "default_home", welcomeMessage = "welcome_message", editable, welcome }

    public init(defaultHome: String? = nil, welcomeMessage: String? = nil, editable: Bool = false, welcome: Welcome? = nil) {
        self.defaultHome = defaultHome; self.welcomeMessage = welcomeMessage; self.editable = editable; self.welcome = welcome
    }

    public static func fetch(_ c: ServerConfig, session: URLSession = .shared) async throws -> WorkspaceHome {
        let data = try await Membership.send(c.url, "/api/workspace/home", method: "GET", body: nil, token: c.token, session: session)
        return try JSONDecoder().decode(WorkspaceHome.self, from: data)
    }

    /// `nil` values clear a setting.
    public static func save(_ c: ServerConfig, defaultHome: String??, welcomeMessage: String??, session: URLSession = .shared) async throws -> WorkspaceHome {
        var body: [String: Any] = [:]
        if let h = defaultHome { body["default_home"] = h ?? NSNull() }
        if let m = welcomeMessage { body["welcome_message"] = m ?? NSNull() }
        let data = try await Membership.send(c.url, "/api/workspace/home", method: "PUT", body: try JSONSerialization.data(withJSONObject: body), token: c.token, session: session)
        return try JSONDecoder().decode(WorkspaceHome.self, from: data)
    }

    /// One place the default home can point to, as the server stores it.
    public struct Choice: Identifiable, Equatable, Sendable {
        public var id: String
        public var title: String
    }

    /// What an admin can pick as the default home, the places every member can open: the
    /// pages everyone has, teams that are not private, projects whose teams are all open
    /// (never a deleted one), and shared views that live in the workspace, an open team or
    /// an open project. Personal views and anything in a private team are left out.
    @MainActor
    public static func choices(in ws: Workspace) -> [Choice] {
        var c = [Choice(id: "inbox", title: "Inbox"), Choice(id: "mine", title: "My issues"), Choice(id: "projects", title: "Projects"), Choice(id: "views", title: "Views")]
        func openTeam(_ id: String) -> Bool { ws.teams[id].map { !$0.isPrivate && $0.isActive } ?? false }
        func openProject(_ id: String) -> Bool {
            guard let p = ws.projects[id], p.deletedAt == nil else { return false }
            return p.teamIds.allSatisfy(openTeam)
        }
        c += ws.sortedTeams.filter { !$0.isPrivate }.map { Choice(id: "team:\($0.id)", title: "\($0.name) issues") }
        c += ws.sortedProjects.filter { openProject($0.id) }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
            .map { Choice(id: "project:\($0.id)", title: "Project: \($0.name)") }
        c += ws.views.values.filter { v in
            guard v.shared else { return false }
            if let t = v.teamId, !openTeam(t) { return false }
            if let p = v.projectId, !openProject(p) { return false }
            return true
        }
        .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        .map { Choice(id: "view:\($0.id)", title: "View: \($0.name)") }
        return c
    }

    public static func markSeen(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/workspace/home/seen", method: "POST", body: Data("{}".utf8), token: c.token, session: session)
    }
}
