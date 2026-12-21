import Foundation

// The update feed ("Pulse" in the code; "Updates" in the apps) and its digests (INBOX-22..26).
// The rules match `server/src/pulse.rs`: the feed is computed from the replica so it is instant,
// the server computes the same thing for the API and sends the digests.

/// How often a person gets a digest of the updates they follow.
public enum PulseSchedule: String, CaseIterable, Codable, Sendable {
    case daily, weekly, never
    public var title: String {
        switch self {
        case .daily: "Every weekday"
        case .weekly: "Weekly on Mondays"
        case .never: "Never"
        }
    }
}

/// The workspace switch (`GET`/`PUT /api/workspace/pulse`): the feed on or off, and the default
/// digest schedule people may override.
public struct PulseSettings: Codable, Hashable, Sendable {
    public var enabled: Bool
    public var schedule: PulseSchedule
    public init(enabled: Bool = false, schedule: PulseSchedule = .weekly) {
        self.enabled = enabled
        self.schedule = schedule
    }
}

/// The feed's tabs.
public enum PulseTab: String, CaseIterable, Sendable {
    case forMe = "for_me", popular, recent
    public var title: String {
        switch self {
        case .forMe: "For me"
        case .popular: "Popular"
        case .recent: "Recent"
        }
    }
}

/// What a custom feed keeps; an empty list matches everything.
public struct PulseFilter: Codable, Hashable, Sendable {
    /// "project", "initiative".
    public var kinds: [String] = []
    public var projects: [String] = []
    public var initiatives: [String] = []
    public var teams: [String] = []
    /// `ProjectHealth` raw values.
    public var health: [String] = []
    public var authors: [String] = []

    public init(kinds: [String] = [], projects: [String] = [], initiatives: [String] = [], teams: [String] = [], health: [String] = [], authors: [String] = []) {
        self.kinds = kinds
        self.projects = projects
        self.initiatives = initiatives
        self.teams = teams
        self.health = health
        self.authors = authors
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func list(_ k: CodingKeys) -> [String] { (try? c.decodeIfPresent([String].self, forKey: k)) ?? [] }
        kinds = list(.kinds); projects = list(.projects); initiatives = list(.initiatives)
        teams = list(.teams); health = list(.health); authors = list(.authors)
    }

    public var isEmpty: Bool { self == PulseFilter() }
}

/// A private saved filter over the feed. Lives in my own `pulse` preference, so nobody else
/// ever receives it.
public struct PulseFeed: Codable, Hashable, Sendable, Identifiable {
    public var id: String
    public var name: String
    public var filter: PulseFilter
    public init(id: String, name: String, filter: PulseFilter) {
        self.id = id
        self.name = name
        self.filter = filter
    }
}

/// When the sidebar shows the feed.
public enum PulseSidebar: String, CaseIterable, Codable, Sendable {
    case always, badged, never
    public var title: String {
        switch self {
        case .always: "Always show"
        case .badged: "Show when badged"
        case .never: "Never show"
        }
    }
}

/// My Pulse choices, synced in `user_preferences` (key `pulse`).
public struct PulsePrefs: Codable, Hashable, Sendable {
    /// nil: the workspace default.
    public var schedule: PulseSchedule?
    /// The zone digests are timed in: the device's, written by the apps, unless I chose one.
    public var timezone: String?
    /// The zone the apps last wrote on their own. While `timezone` still equals it, the apps keep
    /// it in step with the device; a zone I chose (anything else) stays.
    public var timezoneAuto: String?

    /// Whether the apps follow the device's zone (no zone yet, or the one they wrote).
    public var timezoneIsAutomatic: Bool { timezone == nil || timezone == timezoneAuto }
    /// Initiatives whose projects' updates I subscribed to.
    public var initiatives: [String] = []
    /// Teams whose projects' updates I subscribed to.
    public var teams: [String] = []
    public var feeds: [PulseFeed] = []
    public var sidebar: PulseSidebar = .always
    /// When I last opened the feed (the sidebar badge counts what came after).
    public var seenAt: String?

    public init() {}

    enum CodingKeys: String, CodingKey {
        case schedule, timezone, initiatives, teams, feeds, sidebar
        case seenAt = "seen_at"
        case timezoneAuto = "timezone_auto"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        schedule = (try? c.decodeIfPresent(String.self, forKey: .schedule)).flatMap { $0.flatMap(PulseSchedule.init(rawValue:)) }
        timezone = (try? c.decodeIfPresent(String.self, forKey: .timezone)) ?? nil
        timezoneAuto = (try? c.decodeIfPresent(String.self, forKey: .timezoneAuto)) ?? nil
        initiatives = (try? c.decodeIfPresent([String].self, forKey: .initiatives)) ?? []
        teams = (try? c.decodeIfPresent([String].self, forKey: .teams)) ?? []
        feeds = (try? c.decodeIfPresent([PulseFeed].self, forKey: .feeds)) ?? []
        sidebar = (try? c.decodeIfPresent(String.self, forKey: .sidebar)).flatMap { $0.flatMap(PulseSidebar.init(rawValue:)) } ?? .always
        seenAt = (try? c.decodeIfPresent(String.self, forKey: .seenAt)) ?? nil
    }

    /// `schedule` is written as null when it follows the workspace, so the server sees the reset.
    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(schedule?.rawValue, forKey: .schedule)
        try c.encodeIfPresent(timezone, forKey: .timezone)
        try c.encodeIfPresent(timezoneAuto, forKey: .timezoneAuto)
        try c.encode(initiatives, forKey: .initiatives)
        try c.encode(teams, forKey: .teams)
        try c.encode(feeds, forKey: .feeds)
        try c.encode(sidebar, forKey: .sidebar)
        try c.encodeIfPresent(seenAt, forKey: .seenAt)
    }
}

/// One update listed in a digest (`notifications.data.items`).
public struct PulseDigestItem: Hashable, Sendable, Identifiable {
    public var kind: String
    public var updateId: String
    public var targetId: String
    public var targetName: String
    public var userId: String?
    public var health: ProjectHealth
    public var excerpt: String
    public var createdAt: Date?
    public var id: String { updateId }
    public var isProject: Bool { kind == "project" }
}

/// A digest notification's contents.
public struct PulseDigest: Hashable, Sendable {
    public var schedule: PulseSchedule
    /// The local date it went out for (yyyy-MM-dd).
    public var localDate: String
    public var timezone: String
    public var from: Date?
    public var to: Date?
    public var items: [PulseDigestItem]

    public init?(_ n: InboxNotification) {
        guard n.kind == .pulseDigest else { return nil }
        let d = n.data
        schedule = d["schedule"]?.string.flatMap(PulseSchedule.init(rawValue:)) ?? .weekly
        localDate = d["local_date"]?.string ?? ""
        timezone = d["timezone"]?.string ?? "UTC"
        from = Dates.parse(d["from"]?.string)
        to = Dates.parse(d["to"]?.string)
        items = (d["items"]?.array ?? []).compactMap { j in
            guard let o = j.object, let uid = o["update_id"]?.string, let tid = o["target_id"]?.string else { return nil }
            return PulseDigestItem(kind: o["kind"]?.string ?? "project", updateId: uid, targetId: tid, targetName: o["target_name"]?.string ?? "",
                                   userId: o["user_id"]?.string, health: o["health"]?.string.flatMap(ProjectHealth.init(rawValue:)) ?? .onTrack,
                                   excerpt: o["excerpt"]?.string ?? "", createdAt: Dates.parse(o["created_at"]?.string))
        }
    }

    /// "Daily summary" / "Weekly summary".
    public var title: String { schedule == .daily ? "Daily update summary" : "Weekly update summary" }

    /// How many updates of each health, in health order, skipping zeros.
    public var tally: [(ProjectHealth, Int)] {
        ProjectHealth.allCases.compactMap { h in
            let n = items.filter { $0.health == h }.count
            return n > 0 ? (h, n) : nil
        }
    }

    /// The date it went out for, as "Monday, January 4".
    public var dateTitle: String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        f.timeZone = TimeZone(identifier: "UTC")
        guard let d = f.date(from: localDate) else { return localDate }
        f.dateFormat = "EEEE, MMMM d"
        return f.string(from: d)
    }
}

extension Workspace {
    /// The `user_preferences` key of `PulsePrefs`.
    public static let pulseKey = "pulse"

    // MARK: My choices

    private var myPulseRow: UserPreference? {
        guard let me = meId else { return nil }
        return userPreferences.values.first { $0.userId == me && $0.key == Self.pulseKey }
    }

    public var pulsePrefs: PulsePrefs {
        guard let row = myPulseRow, row.value != .null,
              let p = try? JSONCoding.decoder.decode(PulsePrefs.self, from: JSONCoding.encode(row.value)) else { return .init() }
        return p
    }

    public func setPulsePrefs(_ prefs: PulsePrefs) {
        guard let me = meId, let value = try? JSONCoding.decoder.decode(JSON.self, from: JSONCoding.encode(prefs)) else { return }
        if let row = myPulseRow {
            submit([Mutation(entity: UserPreference.entity, id: row.id, kind: "update", data: ["value": value])])
        } else {
            let id = makeId()
            submit([Mutation(entity: UserPreference.entity, id: id, kind: "create", data: ["key": .string(Self.pulseKey), "value": value])])
            patchLocal(entity: UserPreference.entity, id: id, ["user_id": .string(me)])
        }
    }

    public func updatePulsePrefs(_ change: (inout PulsePrefs) -> Void) {
        var p = pulsePrefs
        change(&p)
        if p != pulsePrefs { setPulsePrefs(p) }
    }

    /// The schedule that applies to me: mine, else the workspace's.
    public func effectivePulseSchedule(workspace: PulseSettings) -> PulseSchedule {
        pulsePrefs.schedule ?? workspace.schedule
    }

    /// Records the device's time zone for digest timing: only while there is none yet or it is
    /// still the one the apps wrote last, never over a zone I chose.
    public func notePulseTimeZone(_ zone: TimeZone = .current) {
        let p = pulsePrefs
        guard p.timezoneIsAutomatic, p.timezone != zone.identifier || p.timezoneAuto != zone.identifier else { return }
        updatePulsePrefs { $0.timezone = zone.identifier; $0.timezoneAuto = zone.identifier }
    }

    /// I choose the zone my summaries are timed in; `nil` goes back to following the device.
    public func setPulseTimeZone(_ identifier: String?, device: TimeZone = .current) {
        if let identifier {
            updatePulsePrefs { $0.timezone = identifier }
        } else {
            updatePulsePrefs { $0.timezone = device.identifier; $0.timezoneAuto = device.identifier }
        }
    }

    /// Adds a private feed, returning its id.
    @discardableResult
    public func addPulseFeed(name: String, filter: PulseFilter) -> String {
        let id = makeId()
        updatePulsePrefs { $0.feeds.append(PulseFeed(id: id, name: name, filter: filter)) }
        return id
    }

    public func removePulseFeed(_ id: String) {
        updatePulsePrefs { $0.feeds.removeAll { $0.id == id } }
    }

    public func togglePulseSubscription(initiative id: String) {
        updatePulsePrefs { p in if let i = p.initiatives.firstIndex(of: id) { p.initiatives.remove(at: i) } else { p.initiatives.append(id) } }
    }

    public func togglePulseSubscription(team id: String) {
        updatePulsePrefs { p in if let i = p.teams.firstIndex(of: id) { p.teams.remove(at: i) } else { p.teams.append(id) } }
    }

    // MARK: The feed

    private func liveProject(_ id: String) -> Project? {
        guard let p = projects[id], p.deletedAt == nil else { return nil }
        return p
    }

    /// Every update of a live project or initiative, newest first. While initiatives are switched
    /// off (`initiativesEnabled`), their updates stay out, as on the server.
    public var allPulseUpdates: [InitiativeFeedUpdate] {
        var out: [InitiativeFeedUpdate] = projectUpdates.values.filter { liveProject($0.projectId) != nil }.map(InitiativeFeedUpdate.project)
        if initiativesEnabled {
            out += initiativeUpdates.values.filter { initiatives[$0.initiativeId] != nil }.map(InitiativeFeedUpdate.initiative)
        }
        return out.sorted { $0.createdAt != $1.createdAt ? $0.createdAt > $1.createdAt : $0.id > $1.id }
    }

    /// The projects and initiatives whose updates reach `user` (server: `pulse::Follows`).
    public func pulseFollows(_ user: String) -> (projects: Set<String>, initiatives: Set<String>) {
        let prefs = user == meId ? pulsePrefs : PulsePrefs()
        var ps = Set<String>(), inits = Set<String>()
        let belongs = { (p: Project) in p.leadId == user || p.memberIds.contains(user) }
        for p in projects.values where p.deletedAt == nil && belongs(p) { ps.insert(p.id) }
        for s in projectSubscriptions.values where s.userId == user { ps.insert(s.projectId) }
        for l in initiativeProjects.values {
            if let p = liveProject(l.projectId), belongs(p) { inits.insert(l.initiativeId) }
        }
        var roots = initiatives.values.filter { $0.ownerId == user }.map(\.id)
        roots += prefs.initiatives
        for root in roots where initiatives[root] != nil {
            for i in [root] + descendantIds(of: root) {
                inits.insert(i)
                for l in initiativeProjects.values where l.initiativeId == i { ps.insert(l.projectId) }
            }
        }
        for team in prefs.teams {
            for p in projects.values where p.deletedAt == nil && (p.leadTeamId == team || p.teamIds.contains(team)) { ps.insert(p.id) }
        }
        return (ps, inits)
    }

    public func pulseEngagement(_ u: InitiativeFeedUpdate) -> (reactions: Int, comments: Int) {
        switch u {
        case .project(let x):
            return (reactions.values.filter { $0.target == .projectUpdate(x.id) }.count, comments.values.filter { $0.projectUpdateId == x.id }.count)
        case .initiative(let x):
            return (reactions.values.filter { $0.target == .initiativeUpdate(x.id) }.count, comments.values.filter { $0.initiativeUpdateId == x.id }.count)
        }
    }

    private func pulseTeams(_ u: InitiativeFeedUpdate) -> [String] {
        func of(_ p: Project?) -> [String] { (p?.teamIds ?? []) + (p?.leadTeamId.map { [$0] } ?? []) }
        switch u {
        case .project(let x): return of(projects[x.projectId])
        case .initiative(let x):
            var out = initiatives[x.initiativeId]?.leadTeamId.map { [$0] } ?? []
            for l in initiativeProjects.values where l.initiativeId == x.initiativeId { out += of(projects[l.projectId]) }
            return out
        }
    }

    public func pulseMatches(_ u: InitiativeFeedUpdate, _ f: PulseFilter) -> Bool {
        let (kind, target, health, author): (String, String, ProjectHealth, String?) = {
            switch u {
            case .project(let x): ("project", x.projectId, x.health, x.userId)
            case .initiative(let x): ("initiative", x.initiativeId, x.health, x.userId)
            }
        }()
        if !f.kinds.isEmpty, !f.kinds.contains(kind) { return false }
        if !f.health.isEmpty, !f.health.contains(health.rawValue) { return false }
        if !f.authors.isEmpty, !(author.map(f.authors.contains) ?? false) { return false }
        if !f.projects.isEmpty || !f.initiatives.isEmpty {
            if !(kind == "project" ? f.projects.contains(target) : f.initiatives.contains(target)) { return false }
        }
        if !f.teams.isEmpty, !pulseTeams(u).contains(where: f.teams.contains) { return false }
        return true
    }

    /// The feed for a tab, optionally narrowed by one of my feeds. Popular keeps the last 30 days,
    /// ranked by reactions plus twice the comments, decayed by age in weeks.
    public func pulseFeed(_ tab: PulseTab, feed: String? = nil, now: Date = Date()) -> [InitiativeFeedUpdate] {
        guard let me = meId else { return [] }
        var list = allPulseUpdates
        if tab == .forMe {
            let f = pulseFollows(me)
            list = list.filter { u in
                switch u {
                case .project(let x): f.projects.contains(x.projectId)
                case .initiative(let x): f.initiatives.contains(x.initiativeId)
                }
            }
        }
        if let feed, let filter = pulsePrefs.feeds.first(where: { $0.id == feed })?.filter {
            list = list.filter { pulseMatches($0, filter) }
        }
        if tab == .popular {
            let cutoff = now.addingTimeInterval(-30 * 86_400)
            list = list.filter { $0.createdAt >= cutoff }
            func score(_ u: InitiativeFeedUpdate) -> Double {
                let e = pulseEngagement(u)
                let ageDays = max(0, now.timeIntervalSince(u.createdAt)) / 86_400
                return (Double(e.reactions) + 2 * Double(e.comments)) / (1 + ageDays / 7)
            }
            list = list.map { ($0, score($0)) }.sorted { $0.1 != $1.1 ? $0.1 > $1.1 : $0.0.createdAt > $1.0.createdAt }.map(\.0)
        }
        return list
    }

    /// New updates for me since I last opened the feed, by others (the sidebar badge).
    public func pulseBadge() -> Int {
        guard let me = meId else { return 0 }
        let seen = Dates.parse(pulsePrefs.seenAt) ?? .distantPast
        return pulseFeed(.forMe).filter { u in
            let author: String? = { switch u { case .project(let x): x.userId; case .initiative(let x): x.userId } }()
            return u.createdAt > seen && author != me
        }.count
    }

    public func markPulseSeen(now: Date = Date()) {
        updatePulsePrefs { $0.seenAt = Dates.fractional.string(from: now) }
    }

    // MARK: Digests

    /// The text a digest is read aloud with (INBOX-26): an opening line with the count and the
    /// health tally, then one sentence per update.
    public func pulseNarration(_ d: PulseDigest) -> String {
        var lines: [String] = []
        let n = d.items.count
        let what = n == 1 ? "1 update" : "\(n) updates"
        lines.append("Your \(d.schedule == .daily ? "daily" : "weekly") update summary for \(d.dateTitle). \(what).")
        let tally = d.tally.map { "\($0.1) \($0.0.title.lowercased())" }
        if !tally.isEmpty { lines.append(tally.joined(separator: ", ") + ".") }
        for item in d.items {
            let who = item.userId.flatMap { users[$0]?.name } ?? "Someone"
            let kind = item.isProject ? "project" : "initiative"
            var s = "\(item.targetName), \(kind), \(item.health.title.lowercased()), from \(who)."
            if !item.excerpt.isEmpty { s += " " + item.excerpt }
            lines.append(s)
        }
        return lines.joined(separator: "\n")
    }
}

extension SyncEngine {
    /// The workspace's Pulse switch and default schedule (anyone signed in may read it).
    public func pulseSettings() async throws -> PulseSettings {
        guard let req = request("/api/workspace/pulse") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(PulseSettings.self, from: try await send(req))
    }

    /// Turns the feed on or off, or changes the default schedule (admins only).
    public func setPulseSettings(_ s: PulseSettings) async throws -> PulseSettings {
        guard let req = request("/api/workspace/pulse", method: "PUT", body: JSONCoding.encode(s)) else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(PulseSettings.self, from: try await send(req))
    }
}
