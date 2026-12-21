import Foundation

// The macOS desktop shell: window tabs with their own history,
// pinned tabs, reopening closed tabs (MOB-05, MOB-25, MOB-26), page links behind `tangent://`
// (MOB-03), the pending-sync indicator (MOB-09) and the automatic-update preference (MOB-06).

/// One window tab: where it is, its own back and forward places, and whether it is pinned.
public struct DesktopTab<Location: Hashable & Sendable>: Identifiable, Hashable, Sendable {
    public let id: UUID
    public var location: Location
    public var back: [Location]
    public var forward: [Location]
    public var pinned: Bool

    public init(location: Location, back: [Location] = [], forward: [Location] = [], pinned: Bool = false, id: UUID = UUID()) {
        self.id = id; self.location = location; self.back = back; self.forward = forward; self.pinned = pinned
    }
}

/// A window's tabs. The app keeps the active tab's live place in its own fields and passes it in
/// as `current`; every call that leaves the active tab saves it first. Calls that change which
/// tab is shown return the place to show, or nil when the shown tab stays.
///
/// - Back and forward walk only the active tab's history; a new tab starts with none.
/// - Pinned tabs sit first, in the order they were pinned. They keep their page: moving
///   somewhere new from one opens a new tab after them (`leavePinned`).
/// - Closing records the closed tabs as one batch (a single tab, or "close other tabs");
///   `reopenClosed` brings the newest batch back at its old places.
public struct DesktopTabs<Location: Hashable & Sendable>: Equatable, Sendable {
    public struct ClosedTab: Equatable, Sendable {
        public var tab: DesktopTab<Location>
        public var index: Int
    }
    public struct ClosedBatch: Equatable, Sendable {
        public var tabs: [ClosedTab]
        /// The tab that was shown when the batch closed, if it was among them.
        public var activeId: UUID?
        /// The workspace's undo mark at the close (`Workspace.undoMark`): ⌘Z reopens the batch
        /// unless an undoable edit was recorded after it.
        public var undoMark: Int
    }

    public static var historyLimit: Int { 100 }
    public static var closedLimit: Int { 25 }

    public private(set) var tabs: [DesktopTab<Location>]
    public private(set) var activeTab: Int
    public private(set) var closed: [ClosedBatch] = []

    public init(start: Location) {
        tabs = [DesktopTab(location: start)]
        activeTab = 0
    }

    public init(tabs: [DesktopTab<Location>], activeTab: Int) {
        self.tabs = tabs.isEmpty ? [] : tabs
        self.activeTab = tabs.indices.contains(activeTab) ? activeTab : 0
    }

    public var active: DesktopTab<Location>? { tabs.indices.contains(activeTab) ? tabs[activeTab] : nil }
    public var back: [Location] { active?.back ?? [] }
    public var forward: [Location] { active?.forward ?? [] }
    public var activePinned: Bool { active?.pinned ?? false }
    public var pinnedLocations: [Location] { tabs.filter(\.pinned).map(\.location) }
    private var pinnedCount: Int { tabs.prefix { $0.pinned }.count }

    private mutating func save(_ current: Location) {
        if tabs.indices.contains(activeTab) { tabs[activeTab].location = current }
    }

    // MARK: History

    /// Records `current` before the active tab moves somewhere new.
    public mutating func record(_ current: Location) {
        guard tabs.indices.contains(activeTab) else { return }
        if tabs[activeTab].back.last != current { tabs[activeTab].back.append(current) }
        if tabs[activeTab].back.count > Self.historyLimit { tabs[activeTab].back.removeFirst(tabs[activeTab].back.count - Self.historyLimit) }
        tabs[activeTab].forward = []
    }

    public mutating func goBack(from current: Location) -> Location? {
        guard tabs.indices.contains(activeTab), let l = tabs[activeTab].back.popLast() else { return nil }
        tabs[activeTab].forward.append(current)
        tabs[activeTab].location = l
        return l
    }

    public mutating func goForward(from current: Location) -> Location? {
        guard tabs.indices.contains(activeTab), let l = tabs[activeTab].forward.popLast() else { return nil }
        tabs[activeTab].back.append(current)
        tabs[activeTab].location = l
        return l
    }

    /// Replaces the active tab's history (an account's saved navigation).
    public mutating func setHistory(back: [Location], forward: [Location]) {
        guard tabs.indices.contains(activeTab) else { return }
        tabs[activeTab].back = back
        tabs[activeTab].forward = forward
    }

    // MARK: Tabs

    /// A new tab on `location`, after the others, shown.
    @discardableResult
    public mutating func open(_ location: Location, current: Location) -> Location {
        save(current)
        tabs.append(DesktopTab(location: location))
        activeTab = tabs.count - 1
        return location
    }

    public mutating func select(_ index: Int, current: Location) -> Location? {
        guard index != activeTab, tabs.indices.contains(index) else { return nil }
        save(current)
        activeTab = index
        return tabs[index].location
    }

    /// The pinned tab keeps `current`; a new unpinned tab after the pinned ones takes over on the
    /// same place, with no history, for the move that follows. Returns the place to show.
    @discardableResult
    public mutating func leavePinned(current: Location) -> Location {
        save(current)
        let at = pinnedCount
        tabs.insert(DesktopTab(location: current), at: at)
        activeTab = at
        return current
    }

    /// Pins (to the end of the pinned tabs) or unpins (to the front of the others) a tab.
    public mutating func setPinned(_ index: Int, _ pinned: Bool, current: Location) {
        guard tabs.indices.contains(index), tabs[index].pinned != pinned else { return }
        save(current)
        let activeId = tabs[activeTab].id
        var tab = tabs.remove(at: index)
        tab.pinned = pinned
        tabs.insert(tab, at: pinnedCount)
        activeTab = tabs.firstIndex { $0.id == activeId } ?? 0
    }

    /// Moves a tab (drag in the tab strip); it stays within its group.
    public mutating func move(_ from: Int, to: Int, current: Location) {
        guard tabs.indices.contains(from), tabs.indices.contains(to), from != to else { return }
        save(current)
        let activeId = tabs[activeTab].id
        let tab = tabs.remove(at: from)
        let p = pinnedCount
        let target = tab.pinned ? min(to, p) : max(to, p)
        tabs.insert(tab, at: min(target, tabs.count))
        activeTab = tabs.firstIndex { $0.id == activeId } ?? 0
    }

    /// Pinned tabs saved before a restart, put first. A place already pinned isn't added twice;
    /// one open in an unpinned tab (an account's saved tabs) is pinned in place of a copy.
    public mutating func restorePinned(_ locations: [Location]) {
        let activeId = active?.id
        for l in locations where !pinnedLocations.contains(l) {
            if let i = tabs.firstIndex(where: { !$0.pinned && $0.location == l }) {
                var tab = tabs.remove(at: i)
                tab.pinned = true
                tabs.insert(tab, at: pinnedCount)
            } else {
                tabs.insert(DesktopTab(location: l, pinned: true), at: pinnedCount)
            }
        }
        activeTab = tabs.firstIndex { $0.id == activeId } ?? 0
    }

    // MARK: Closing and reopening

    /// Closes these tabs as one batch. The last tab never closes; when every tab is named, the
    /// shown one stays. Returns the place to show when the shown tab closed.
    @discardableResult
    public mutating func close(_ indices: [Int], current: Location, undoMark: Int = 0) -> Location? {
        var drop = Set(indices.filter(tabs.indices.contains))
        if drop.count == tabs.count { drop.remove(activeTab) }
        guard !drop.isEmpty else { return nil }
        save(current)
        let activeId = tabs[activeTab].id
        let batch = drop.sorted().map { ClosedTab(tab: tabs[$0], index: $0) }
        closed.append(ClosedBatch(tabs: batch, activeId: drop.contains(activeTab) ? activeId : nil, undoMark: undoMark))
        if closed.count > Self.closedLimit { closed.removeFirst(closed.count - Self.closedLimit) }
        let shownClosed = drop.contains(activeTab)
        // After closing the shown tab, the nearest tab to its right (else left) is shown.
        let survivorsRight = tabs.indices.filter { $0 > activeTab && !drop.contains($0) }
        let survivorsLeft = tabs.indices.filter { $0 < activeTab && !drop.contains($0) }
        let nextId = shownClosed ? (survivorsRight.first ?? survivorsLeft.last).map { tabs[$0].id } : activeId
        tabs = tabs.enumerated().filter { !drop.contains($0.offset) }.map(\.element)
        activeTab = tabs.firstIndex { $0.id == nextId } ?? 0
        return shownClosed ? tabs[activeTab].location : nil
    }

    /// Closes every tab but `index`, keeping pinned tabs (as browsers do).
    @discardableResult
    public mutating func closeOthers(_ index: Int, current: Location, undoMark: Int = 0) -> Location? {
        guard tabs.indices.contains(index) else { return nil }
        let shown = select(index, current: current)
        let after = close(tabs.indices.filter { $0 != index && !tabs[$0].pinned }, current: tabs[activeTab].location, undoMark: undoMark)
        return after ?? shown
    }

    /// Closes the unpinned tabs after `index`.
    @discardableResult
    public mutating func closeToRight(_ index: Int, current: Location, undoMark: Int = 0) -> Location? {
        guard tabs.indices.contains(index) else { return nil }
        return close(tabs.indices.filter { $0 > index && !tabs[$0].pinned }, current: current, undoMark: undoMark)
    }

    /// ⌘Z: reopening tabs wins only when no undoable edit was recorded after they closed.
    /// `lastEdit` is the mark of the newest entry on the undo stack (`Workspace.lastUndoableEdit`),
    /// so a full stack (where its depth stops growing) still tells the two apart.
    public func undoReopensTabs(lastEdit: Int?) -> Bool {
        guard let last = closed.last else { return false }
        return (lastEdit ?? 0) <= last.undoMark
    }

    /// Brings back the newest closed batch at its old places and shows the tab that was shown
    /// then (else the last one restored). Returns the place to show.
    public mutating func reopenClosed(current: Location) -> Location? {
        guard let batch = closed.popLast() else { return nil }
        save(current)
        for c in batch.tabs.sorted(by: { $0.index < $1.index }) {
            var tab = c.tab
            // A pinned tab whose place is pinned again since comes back unpinned.
            if tab.pinned, pinnedLocations.contains(tab.location) { tab.pinned = false }
            // A restored tab keeps its group: never an unpinned tab among the pinned ones.
            let p = pinnedCount
            let at = tab.pinned ? min(c.index, p) : max(min(c.index, tabs.count), p)
            tabs.insert(tab, at: min(at, tabs.count))
        }
        let show = batch.activeId ?? batch.tabs.last?.tab.id
        activeTab = tabs.firstIndex { $0.id == show } ?? activeTab
        return tabs[activeTab].location
    }
}

/// Pinned tabs on disk: one JSON array of each tab's encoded place.
public enum PinnedTabStore {
    public static func encode(_ places: [String]) -> String {
        (try? String(decoding: JSONEncoder().encode(places), as: UTF8.self)) ?? "[]"
    }

    public static func decode(_ s: String?) -> [String] {
        guard let s, let a = try? JSONDecoder().decode([String].self, from: Data(s.utf8)) else { return [] }
        return a
    }

    /// The defaults key for an account's pinned tabs: one list per server and person.
    public static func key(server: URL?, userId: String?) -> String {
        "pinnedTabs|\(server?.absoluteString ?? "-")|\(userId ?? "-")"
    }
}

// MARK: - Page links (MOB-03)

/// `tangent://` in front of a server page address opens that page in the app:
/// `tangent://tracker.example/issue/TNG-12` → `tangent://issue/TNG-12`. The first part after
/// `tangent://` is the server (the app's own link kinds are never a server name).
public enum PageLink {
    /// The link kinds the app owns (`docs/links.md`).
    public static let appKinds: Set<String> = [
        "connect", "settings", "new", "issue", "milestone", "project", "view", "project-update", "initiative-update", "document", "review",
        "comment", "sidebar", "team", "my-issues", "cycle", "label", "issues", "initiative", "user", "customer",
    ]

    /// The link with an `http(s)://` typed after `tangent://` removed.
    static func unwrapped(_ url: URL) -> URL? {
        let s = url.absoluteString
        for prefix in ["tangent://https://", "tangent://http://"] where s.lowercased().hasPrefix(prefix) {
            return URL(string: "tangent://" + s.dropFirst(prefix.count))
        }
        return url
    }

    /// The app link a page address names, or nil when `url` is already an app link, not a
    /// `tangent://` link, or names no page.
    public static func appLink(_ url: URL) -> URL? {
        guard url.scheme?.lowercased() == "tangent", let u = unwrapped(url),
              let comps = URLComponents(url: u, resolvingAgainstBaseURL: false),
              let host = comps.host, !host.isEmpty, !appKinds.contains(host.lowercased()) else { return nil }
        let path = comps.percentEncodedPath.split(separator: "/").joined(separator: "/")
        guard let first = path.split(separator: "/").first, appKinds.contains(String(first)) else { return nil }
        var out = "tangent://" + path
        if let q = comps.percentEncodedQuery { out += "?" + q }
        if let f = comps.percentEncodedFragment { out += "#" + f }
        return URL(string: out)
    }

    /// The server a page link names, with its port: "tracker.example:8080".
    public static func host(of url: URL) -> String? {
        guard let u = unwrapped(url), let comps = URLComponents(url: u, resolvingAgainstBaseURL: false), let h = comps.host else { return nil }
        return comps.port.map { "\(h):\($0)" } ?? h
    }

    /// "This link is for <host>. Tangent is connected to <host>." Ports are named whenever the
    /// server has one, and on both sides when only the port differs.
    public static func otherServerNotice(host: String, server: URL) -> String {
        let parts = host.split(separator: ":", maxSplits: 1).map(String.init)
        let defaultPort = server.scheme == "https" ? 443 : 80
        let serverHost = server.host ?? "another server"
        let sameName = parts[0].lowercased() == serverHost.lowercased()
        let linkText = parts.count > 1 || !sameName ? host : "\(host):\(defaultPort)"
        let serverText = server.port.map { "\(serverHost):\($0)" } ?? (sameName ? "\(serverHost):\(defaultPort)" : serverHost)
        return "This link is for \(linkText). Tangent is connected to \(serverText)."
    }

    /// Whether `host` ("name[:port]") is the server the app is connected to.
    public static func sameServer(_ host: String, _ server: URL) -> Bool {
        let parts = host.split(separator: ":", maxSplits: 1).map(String.init)
        let defaultPort = server.scheme == "https" ? 443 : 80
        let port = parts.count > 1 ? Int(parts[1]) : defaultPort
        return parts[0].lowercased() == server.host?.lowercased() && port == (server.port ?? defaultPort)
    }
}

// MARK: - Pending sync (MOB-09)

/// "Syncing 12" beside the workspace name when changes queue up (10 or more) or the oldest one
/// has waited 2 seconds; nothing while sends go through normally.
public enum SyncBacklog {
    public static let manyChanges = 10
    public static let slowAfter: TimeInterval = 2

    public static func label(pending: Int, waiting: TimeInterval) -> String? {
        guard pending > 0, pending >= manyChanges || waiting >= slowAfter else { return nil }
        return "Syncing \(pending > 999 ? "999+" : "\(pending)")"
    }
}

/// The pending-sync clock: how long the outbox has waited, ticked by its own timer (the window
/// need not be drawn). `tick` returns the label to show, if any.
public struct SyncBacklogClock: Sendable {
    public private(set) var label: String?
    public private(set) var pending = 0
    private var since: Date?

    public init() {}

    @discardableResult
    public mutating func tick(pending n: Int, now: Date) -> String? {
        if n == 0 { since = nil } else if since == nil { since = now }
        pending = n
        label = SyncBacklog.label(pending: n, waiting: since.map { now.timeIntervalSince($0) } ?? 0)
        return label
    }
}

/// A single device-local Inbox notice. Never send a connection problem through the outbox.
public struct SyncInboxState: Sendable {
    public enum Notice: Equatable, Sendable {
        case unavailable, signIn, stalled

        public var title: String {
            switch self {
            case .unavailable: "Can't reach the server"
            case .signIn: "Sign in again to sync"
            case .stalled: "Changes haven't synced"
            }
        }

        public func detail(pending: Int) -> String {
            if pending == 1 { return "1 change is waiting on this Mac." }
            if pending > 1 { return "\(pending) changes are waiting on this Mac." }
            return self == .signIn ? "The server rejected your sign-in." : "Tangent will try again automatically."
        }
    }

    private var accountID: String?
    private var problem: Notice?
    private var waitingSince: Date?
    private var lastPending = 0

    public init() {}

    public mutating func update(account: String?, status: SyncEngine.Status, pending: Int, now: Date) -> Notice? {
        if account != accountID {
            self = Self()
            accountID = account
        }
        guard account != nil else { return nil }
        if pending == 0 { waitingSince = nil }
        else if waitingSince == nil || pending < lastPending { waitingSince = now }
        lastPending = pending
        switch status {
        case .offline: problem = .unavailable
        case .failed(let reason):
            problem = reason == SyncEngine.invalidTokenMessage ? .signIn : .unavailable
        case .connecting: break  // Keep the same notice through the next attempt.
        case .live:
            problem = waitingSince.map { now.timeIntervalSince($0) >= 15 } == true ? .stalled : nil
        }
        return problem
    }
}

/// Window-tab keys that leave text fields alone.
public enum TabKeys {
    /// ⇧⌘T reopens closed tabs only outside text fields and only when something can reopen;
    /// otherwise the key passes on.
    public static func reopenHandles(typing: Bool, canReopen: Bool) -> Bool { !typing && canReopen }
}

// MARK: - Automatic updates (MOB-06)

/// Whether the Mac app updates itself in the background. On by default; off with
/// `defaults write org.tangent.Tangent AutoUpdateDisabled -bool YES` (this person) or the same
/// key in a configuration profile (MDM), which the app shows as managed.
public struct AppUpdatePolicy {
    public static let disabledKey = "AutoUpdateDisabled"
    /// Where updates come from when an admin points the app at their own feed.
    public static let feedKey = "UpdateFeedURL"

    let defaults: UserDefaults

    public init(defaults: UserDefaults = .standard) { self.defaults = defaults }

    public var automatic: Bool { !defaults.bool(forKey: Self.disabledKey) }

    /// Set by a configuration profile, so this person can't change it.
    public var managed: Bool {
        #if os(macOS)
        defaults.objectIsForced(forKey: Self.disabledKey)
        #else
        false
        #endif
    }

    /// The appcast: the admin's key, else the bundle's `SUFeedURL`; http(s) only.
    public func feedURL(bundleFeed: String?) -> URL? {
        for s in [defaults.string(forKey: Self.feedKey), bundleFeed] {
            if let s, let u = URL(string: s), ["http", "https"].contains(u.scheme ?? ""), u.host != nil { return u }
        }
        return nil
    }
}
