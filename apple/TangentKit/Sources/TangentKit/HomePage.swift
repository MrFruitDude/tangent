import Foundation

// What the workspace's home and a team's overview show: widgets in an order that admins (or a
// team's owners) arrange for everyone, and the numbers in them. The server counts and keeps both
// (server/src/home/page.rs and layout.rs).

// MARK: - Widgets

/// One kind of widget this app can draw.
public enum HomeWidgetKind: String, CaseIterable, Sendable {
    case glance, activity, contributions, agents, projects, topics, pinned, documents, updates

    public var title: String {
        switch self {
        case .glance: "At a glance"
        case .activity: "Activity"
        case .contributions: "Contributions"
        case .agents: "Agents now"
        case .projects: "Projects"
        case .topics: "Hot topics"
        case .pinned: "Pinned"
        case .documents: "Recent documents"
        case .updates: "Updates"
        }
    }

    /// What it is for, in the list of widgets to add.
    public func line(team: Bool) -> String {
        switch self {
        case .glance: "Open, started and finished work, and what is overdue."
        case .activity: "What was created and completed, by people and by agents."
        case .contributions: team ? "Who got how much done in the last 30 days." : "What each team got done in the last 30 days."
        case .agents: "What agents are working on, and which ones need a person."
        case .projects: "How running projects are doing, those in trouble first."
        case .topics: "What people and agents discuss and change the most."
        case .pinned: "Documents, issues, projects, views and links to keep at hand."
        case .documents: "The documents that changed last."
        case .updates: "The latest project and initiative updates."
        }
    }
}

public struct HomeWidget: Hashable, Sendable, Identifiable {
    public enum Width: String, Sendable { case half, full }

    /// As the server keeps it: a newer app may have put one here that this one can't draw.
    public var name: String
    public var width: Width
    public var id: String { name }
    public var kind: HomeWidgetKind? { HomeWidgetKind(rawValue: name) }

    public init(_ kind: HomeWidgetKind, _ width: Width) { (self.name, self.width) = (kind.rawValue, width) }

    init?(json: JSON) {
        guard case .object(let o) = json, let name = o["kind"]?.string else { return nil }
        self.name = name
        self.width = o["width"]?.string.flatMap(Width.init(rawValue:)) ?? .full
    }

    var json: JSON { .object(["kind": .string(name), "width": .string(width.rawValue)]) }
}

/// The widgets of a home, in order.
public struct HomeLayout: Hashable, Sendable {
    public var widgets: [HomeWidget]

    public init(_ widgets: [HomeWidget]) { self.widgets = widgets }

    /// What a home shows until someone arranges it.
    public static let standard = HomeLayout([
        HomeWidget(.glance, .full),
        HomeWidget(.activity, .half), HomeWidget(.contributions, .half),
        HomeWidget(.agents, .half), HomeWidget(.projects, .half),
        HomeWidget(.topics, .half), HomeWidget(.pinned, .half),
        HomeWidget(.documents, .half), HomeWidget(.updates, .half),
    ])

    public var isStandard: Bool { self == .standard }

    /// The rows of the page: two halves that follow each other stand side by side. A half with no
    /// partner takes the whole row, so that the page never has a hole. In a narrow window every
    /// widget has its own row.
    public func rows(narrow: Bool = false) -> [[HomeWidgetKind]] {
        var out: [[HomeWidgetKind]] = []
        var waiting = false
        for w in widgets {
            guard let kind = w.kind else { continue }
            if waiting, w.width == .half, !narrow {
                out[out.count - 1].append(kind)
                waiting = false
            } else {
                out.append([kind])
                waiting = w.width == .half
            }
        }
        return out
    }

    /// The widgets that can still be added.
    public var missing: [HomeWidgetKind] { HomeWidgetKind.allCases.filter { k in !widgets.contains { $0.kind == k } } }

    public func width(_ kind: HomeWidgetKind) -> HomeWidget.Width? { widgets.first { $0.kind == kind }?.width }

    public mutating func setWidth(_ kind: HomeWidgetKind, _ width: HomeWidget.Width) {
        guard let i = widgets.firstIndex(where: { $0.kind == kind }) else { return }
        widgets[i].width = width
    }

    public mutating func remove(_ kind: HomeWidgetKind) { widgets.removeAll { $0.kind == kind } }

    /// Adds it at the end.
    public mutating func add(_ kind: HomeWidgetKind) {
        guard width(kind) == nil else { return }
        widgets.append(Self.standard.widgets.first { $0.kind == kind } ?? HomeWidget(kind, .half))
    }

    /// Drops one widget on another: it takes that one's place, and the others make room.
    public mutating func move(_ kind: HomeWidgetKind, onto target: HomeWidgetKind) {
        guard kind != target, let from = widgets.firstIndex(where: { $0.kind == kind }), let to = widgets.firstIndex(where: { $0.kind == target }) else { return }
        let w = widgets.remove(at: from)
        widgets.insert(w, at: to)
    }

    /// One step up or down, for the keyboard and VoiceOver.
    public mutating func step(_ kind: HomeWidgetKind, by offset: Int) {
        let known = widgets.compactMap(\.kind)
        guard let i = known.firstIndex(of: kind), known.indices.contains(i + offset) else { return }
        move(kind, onto: known[i + offset])
    }
}

extension HomeKind {
    /// The id of its layout, the same on the server (`home::layout::id_of`).
    var layoutId: String { teamId.map { "home-\($0)" } ?? "home" }
}

extension Workspace {
    static let layoutEntity = "home_layouts"

    /// How a home is arranged: as someone left it, else the standard way.
    public func homeLayout(_ home: HomeKind) -> HomeLayout {
        guard let row = rawRow(Self.layoutEntity, home.layoutId), case .array(let list)? = row["widgets"] else { return .standard }
        return HomeLayout(list.compactMap(HomeWidget.init(json:)))
    }

    /// Whether I may arrange a home: admins the workspace's, a team's owners (and admins) theirs.
    public func canArrangeHome(_ home: HomeKind) -> Bool {
        switch home {
        case .workspace: me?.isAdmin == true
        case .team(let t): TeamRules.manages(self, team: t)
        case .cycle: false
        }
    }

    public func setHomeLayout(_ home: HomeKind, _ layout: HomeLayout) {
        guard canArrangeHome(home), layout != homeLayout(home) else { return }
        if layout.isStandard { resetHomeLayout(home); return }
        let widgets: JSON = .array(layout.widgets.map(\.json))
        if rawRow(Self.layoutEntity, home.layoutId) != nil {
            submit([Mutation(entity: Self.layoutEntity, id: home.layoutId, kind: "update", data: ["widgets": widgets])])
        } else {
            var data: Row = ["widgets": widgets]
            if let t = home.teamId { data["team_id"] = .string(t) }
            submit([Mutation(entity: Self.layoutEntity, id: home.layoutId, kind: "create", data: data)])
        }
    }

    public func resetHomeLayout(_ home: HomeKind) {
        guard canArrangeHome(home), rawRow(Self.layoutEntity, home.layoutId) != nil else { return }
        submit([Mutation(entity: Self.layoutEntity, id: home.layoutId, kind: "delete")])
    }
}

// MARK: - Numbers

/// Everything `GET /api/home` counted for one home. Names and titles come from the replica.
public struct HomeSummary: Decodable, Hashable, Sendable {
    /// This week, and last week up to the same moment.
    public struct Compared: Decodable, Hashable, Sendable {
        public var now: Int
        public var before: Int

        /// "5 more than by now last week". Nil when there is nothing to compare.
        public var note: String? {
            if now == 0 && before == 0 { return nil }
            if now == before { return "Same as by now last week" }
            return "\(abs(now - before).formatted()) \(now > before ? "more" : "fewer") than by now last week"
        }
    }

    public struct Glance: Decodable, Hashable, Sendable {
        public var open: Int
        public var started: Int
        public var overdue: Int
        public var dueSoon: Int
        public var created: Compared
        public var completed: Compared

        enum CodingKeys: String, CodingKey {
            case open, started, overdue, created, completed
            case dueSoon = "due_soon"
        }
    }

    /// A number split by who did it. The server sends `[people, agents]`.
    public struct Split: Decodable, Hashable, Sendable {
        public var people: Int
        public var agents: Int
        public var total: Int { people + agents }

        public init(people: Int, agents: Int) { (self.people, self.agents) = (people, agents) }
        public init(from decoder: Decoder) throws {
            let n = try decoder.singleValueContainer().decode([Int].self)
            guard n.count == 2 else { throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "not people and agents")) }
            (people, agents) = (n[0], n[1])
        }
    }

    public struct Series: Decodable, Hashable, Sendable {
        /// When each day or week begins; the last one is not over.
        public var starts: [Date]
        public var created: [Split]
        public var completed: [Split]

        enum CodingKeys: String, CodingKey { case starts, created, completed }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            starts = try c.decode([String].self, forKey: .starts).compactMap(Dates.parse)
            created = try c.decode([Split].self, forKey: .created)
            completed = try c.decode([Split].self, forKey: .completed)
            guard starts.count == created.count, starts.count == completed.count, !starts.isEmpty else {
                throw DecodingError.dataCorruptedError(forKey: .starts, in: c, debugDescription: "counts and times don't match")
            }
        }

        /// The highest bar of both charts, which share a scale.
        public var highest: Int { (created + completed).map(\.total).max() ?? 0 }
        public static func sum(_ all: [Split]) -> Split { all.reduce(Split(people: 0, agents: 0)) { Split(people: $0.people + $1.people, agents: $0.agents + $1.agents) } }
    }

    public struct Activity: Decodable, Hashable, Sendable {
        public var days: Series
        public var weeks: Series
    }

    /// One person's or agent's share, or one team's.
    public struct TeamShare: Decodable, Hashable, Sendable, Identifiable {
        public var teamId: String
        public var completed: Split
        public var created: Split
        public var id: String { teamId }
        enum CodingKeys: String, CodingKey { case completed, created; case teamId = "team_id" }
    }

    public struct MemberShare: Decodable, Hashable, Sendable, Identifiable {
        public var agentId: String?
        public var userId: String?
        public var completed: Int
        public var created: Int
        public var id: String { agentId ?? userId ?? "" }
        enum CodingKeys: String, CodingKey { case completed, created; case agentId = "agent_id"; case userId = "user_id" }
    }

    public struct Members: Decodable, Hashable, Sendable {
        public var rows: [MemberShare]
        /// How many there are; `rows` has the first ones.
        public var total: Int
        public var completed: Int
        public var created: Int
    }

    public struct Contributions: Decodable, Hashable, Sendable {
        /// The workspace's page.
        public var teams: [TeamShare]?
        public var teamsTotal: Int?
        /// A team's page.
        public var people: Members?
        public var agents: Members?
        enum CodingKeys: String, CodingKey { case teams, people, agents; case teamsTotal = "teams_total" }

        public var isEmpty: Bool { (teams ?? []).isEmpty && (people?.total ?? 0) == 0 && (agents?.total ?? 0) == 0 }
    }

    public struct ProjectRow: Decodable, Hashable, Sendable, Identifiable {
        public enum Trouble: String, Sendable {
            case offTrack = "off_track", atRisk = "at_risk", late, noUpdate = "no_update"
            public var title: String {
                switch self {
                case .offTrack: "Off track"
                case .atRisk: "At risk"
                case .late: "Past its target date"
                case .noUpdate: "Update overdue"
                }
            }
        }

        public var id: String
        private var troubleName: String?
        public var total: Int
        public var completed: Int
        public var started: Int
        public var trouble: Trouble? { troubleName.flatMap(Trouble.init(rawValue:)) }
        public var fraction: Double { total == 0 ? 0 : Double(completed) / Double(total) }
        enum CodingKeys: String, CodingKey { case id, total, completed, started; case troubleName = "trouble" }
    }

    public struct Projects: Decodable, Hashable, Sendable {
        public var total: Int
        public var inTrouble: Int
        public var rows: [ProjectRow]
        enum CodingKeys: String, CodingKey { case total, rows; case inTrouble = "in_trouble" }
    }

    public struct InitiativeRow: Decodable, Hashable, Sendable, Identifiable {
        public var id: String
        public var projects: Int
        public var completed: Int
    }

    public struct Topic: Decodable, Hashable, Sendable, Identifiable {
        public var kind: String
        public var id: String
        public var score: Int
        public var comments: Int
        public var changes: Int
        public var people: Int
        public var agents: Int
        public var isIssue: Bool { kind == "issue" }

        /// "6 comments, 12 changes".
        public var reason: String {
            let parts = [(comments, "comment"), (changes, "change")].filter { $0.0 > 0 }.map { "\($0.0.formatted()) \($0.1)\($0.0 == 1 ? "" : "s")" }
            return parts.joined(separator: ", ")
        }
    }

    public struct Update: Decodable, Hashable, Sendable, Identifiable {
        public var kind: String
        public var id: String
    }

    public var weekStart: Date
    public var glance: Glance
    public var activity: Activity
    public var contributions: Contributions
    /// The board of agents, with the first working and waiting cards. Nil for guests: they don't
    /// learn who the agents are.
    public var agents: AgentBoard?
    public var projects: Projects
    public var initiatives: [InitiativeRow]
    public var topics: [Topic]
    public var documents: [String]
    public var updates: [Update]

    enum CodingKeys: String, CodingKey {
        case glance, activity, contributions, agents, projects, initiatives, topics, documents, updates
        case weekStart = "week_start"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let week = try c.decode(String.self, forKey: .weekStart)
        guard let start = Dates.parse(week) else { throw DecodingError.dataCorruptedError(forKey: .weekStart, in: c, debugDescription: "not a time: \(week)") }
        weekStart = start
        glance = try c.decode(Glance.self, forKey: .glance)
        activity = try c.decode(Activity.self, forKey: .activity)
        contributions = try c.decode(Contributions.self, forKey: .contributions)
        agents = try c.decodeIfPresent(AgentBoard.self, forKey: .agents)
        projects = try c.decode(Projects.self, forKey: .projects)
        initiatives = try c.decode([InitiativeRow].self, forKey: .initiatives)
        topics = try c.decode([Topic].self, forKey: .topics)
        documents = try c.decode([String].self, forKey: .documents)
        updates = try c.decode([Update].self, forKey: .updates)
    }
}

/// The server predates the page.
public struct HomeUnsupported: Error {}

/// When to ask again. Every edit in a busy workspace would otherwise ask at once.
public enum HomeRefresh {
    /// `waited` seconds after the last answer, which took `took`. Something `changed`: soon, and
    /// less often on a server that needs longer. Nothing did: when the board of agents says that
    /// time alone may have changed something (`recheck`), and every few minutes.
    public static func isDue(waited: TimeInterval, took: TimeInterval, changed: Bool, failed: Bool, recheck: Int? = nil) -> Bool {
        if failed { return waited >= 30 }
        return waited >= (changed ? min(30, max(4, took * 20)) : Double(min(300, max(5, recheck ?? 300))))
    }
}

extension AgentBoard {
    /// The cards a home has room for, in the board's order: working, then waiting. Those that
    /// wait always get up to half of the rows, so that busy agents never hide them.
    public func few(_ most: Int = 6) -> [AgentCard] {
        let (working, waiting) = (column(.working).cards, column(.waiting).cards)
        let asking = min(waiting.count, max(most / 2, most - working.count))
        return Array(working.prefix(most - asking)) + Array(waiting.prefix(asking))
    }
}

extension AgentFilter {
    /// What the board shows for one of a home's states, or for all of them.
    public init(home: HomeKind, state: AgentCard.State? = nil) {
        self.init()
        if let team = home.teamId { self[.team] = [team] }
        if let state { self[.state] = [state.rawValue] }
    }
}

extension SyncEngine {
    /// Counts one home. The answer is kept for the next time the page opens.
    public func homeSummary(_ home: HomeKind, timeZone: TimeZone = .current) async throws -> HomeSummary {
        var parts = URLComponents()
        parts.queryItems = [URLQueryItem(name: "time_zone", value: timeZone.identifier)] + (home.teamId.map { [URLQueryItem(name: "team", value: $0)] } ?? [])
        let query = (parts.percentEncodedQuery ?? "").replacingOccurrences(of: "+", with: "%2B")
        guard let req = request("/api/home?\(query)") else { throw SyncError.badResponse(0) }
        let me = workspace.meId
        do {
            let data = try await send(req)
            let summary = try JSONDecoder().decode(HomeSummary.self, from: data)
            if workspace.meId == me { workspace.keepHomeSummary(home, data) }
            return summary
        } catch SyncError.badResponse(404) {
            throw HomeUnsupported()
        }
    }
}

extension Workspace {
    private func summaryKey(_ home: HomeKind) -> String { "\(home.layoutId)|\(meId ?? "")" }

    func keepHomeSummary(_ home: HomeKind, _ data: Data) { store.setMeta(summaryKey(home), String(data: data, encoding: .utf8)) }

    /// The last answer for a home, to show while a new one is on its way.
    public func keptHomeSummary(_ home: HomeKind) -> HomeSummary? {
        store.meta(summaryKey(home)).flatMap { try? JSONDecoder().decode(HomeSummary.self, from: Data($0.utf8)) }
    }
}

// MARK: - The issues behind a number

public enum HomeMetric: String, CaseIterable, Sendable {
    case open, started, completed, created, overdue, dueSoon

    /// The title of its list.
    public var title: String {
        switch self {
        case .open: "Open issues"
        case .started: "Started issues"
        case .completed: "Completed this week"
        case .created: "Created this week"
        case .overdue: "Overdue issues"
        case .dueSoon: "Due in the next 7 days"
        }
    }
}

extension Workspace {
    /// The issues a number counts, by the server's rules (server/src/home/page.rs), newest first.
    public func homeIssues(_ metric: HomeMetric, team: String? = nil, weekStart: Date, now: Date = Date(), calendar: Calendar = .current) -> [Issue] {
        let today = Self.day(now, calendar)
        let soon = Self.day(calendar.date(byAdding: .day, value: 7, to: now) ?? now, calendar)
        return issues.values.filter { i in
            guard i.trashedAt == nil, team == nil ? teams[i.teamId] != nil : i.teamId == team else { return false }
            switch metric {
            case .completed: return i.completedAt.map { $0 >= weekStart } ?? false
            case .created: return i.createdAt >= weekStart
            case .open, .started, .overdue, .dueSoon: break
            }
            guard i.archivedAt == nil, let type = states[i.stateId]?.type, !type.isClosed else { return false }
            switch metric {
            case .started: return type == .started
            case .overdue: return i.dueDate.map { $0 < today } ?? false
            case .dueSoon: return i.dueDate.map { $0 >= today && $0 < soon } ?? false
            default: return true
            }
        }
        .sorted { ($0.createdAt, $0.id) > ($1.createdAt, $1.id) }
    }

    private static func day(_ date: Date, _ calendar: Calendar) -> String {
        let c = calendar.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", c.year ?? 0, c.month ?? 0, c.day ?? 0)
    }
}

// MARK: - Pins

/// Something that can be pinned.
public enum HomePin: Hashable, Sendable {
    case document(String), issue(String), project(String), view(String), link(String)
}

extension Workspace {
    /// What a dropped or typed text names: a Tangent link, an issue such as TNG-12, cards dragged
    /// from a board, a project's row, or a web address.
    public func homePin(from text: String) -> HomePin? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty, !t.contains(where: \.isNewline) else { return nil }
        if t.hasPrefix("tangent-issues:") {
            return t.dropFirst("tangent-issues:".count).split(separator: ",").first.map(String.init).flatMap { issues[$0] != nil ? .issue($0) : nil }
        }
        if let url = URL(string: t), url.scheme == "tangent", let id = url.pathComponents.dropFirst().first {
            switch url.host {
            case "document": return documents[id] != nil ? .document(id) : nil
            case "project": return projects[id] != nil ? .project(id) : nil
            case "view": return views[id] != nil ? .view(id) : nil
            case "issue": return (self.issue(forKey: id) ?? issues[id]).map { .issue($0.id) }
            default: return nil
            }
        }
        if projects[t] != nil { return .project(t) }
        if let found = self.issue(forKey: t) { return .issue(found.id) }
        if let link = Self.webAddress(t) { return .link(link) }
        return nil
    }

    /// `text` as a web address, also typed without "https://". Nil for anything else.
    nonisolated static func webAddress(_ text: String) -> String? {
        guard !text.contains(" ") else { return nil }
        if let url = URL(string: text), let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme), url.host()?.isEmpty == false { return text }
        guard !text.contains(":"), !text.contains("@"), let url = URL(string: "https://\(text)"), let host = url.host(), host.contains("."),
              let last = host.split(separator: ".").last, last.count >= 2, last.allSatisfy(\.isLetter) else { return nil }
        return "https://\(text)"
    }

    /// Why this can't be pinned here, or nil. The server has the same rules (team_home.rs).
    public func homePinTrouble(_ pin: HomePin, home: HomeKind) -> String? {
        if homeResources(home: home).contains(where: { $0.pinned && $0.pin == pin }) { return "It is already pinned." }
        let hidden = home == .workspace ? "Not everyone in the workspace can open it." : "Not everyone in the team can open it."
        func open(_ teamIds: [String]) -> Bool { teamIds.contains { $0 == home.teamId || teams[$0]?.isPrivate == false } }
        switch pin {
        case .link: return nil
        case .document(let id):
            guard let d = documents[id] else { return hidden }
            if place(ofDocument: id) == .personal { return "Only you can open it. Move it to a team or the workspace first." }
            return belongs(d, home) ? nil : home == .workspace ? hidden : "It belongs to another team."
        case .issue(let id): return issues[id].map { open([$0.teamId]) } == true ? nil : hidden
        case .project(let id):
            guard let p = projects[id] else { return hidden }
            return p.teamIds.isEmpty || open(p.teamIds) ? nil : hidden
        case .view(let id):
            guard let v = views[id] else { return hidden }
            if !v.shared { return "Only you can open it. Share the view first." }
            let place = v.teamId.map { [$0] } ?? v.projectId.flatMap { projects[$0]?.teamIds } ?? []
            return place.isEmpty || open(place) ? nil : hidden
        }
    }

    /// Pins something. What is on the page already but not pinned becomes pinned.
    @discardableResult
    public func addHomePin(_ pin: HomePin, home: HomeKind) -> String? {
        guard canEditHome(home), homePinTrouble(pin, home: home) == nil else { return nil }
        if let there = homeResources(home: home).first(where: { $0.pin == pin }) {
            setHomePinned(there.id, true)
            return there.id
        }
        switch pin {
        case .link(let url): return addHomeLink(home: home, url: url, label: Self.linkLabel(url), pinned: true)
        case .document(let id): return addHomeDocument(home: home, documentId: id, pinned: true)
        case .issue(let id): return addHomeThing(home: home, field: "issue_id", id)
        case .project(let id): return addHomeThing(home: home, field: "project_id", id)
        case .view(let id): return addHomeThing(home: home, field: "view_id", id)
        }
    }

    /// "figma.com" and not the whole address, until someone gives it a name.
    nonisolated static func linkLabel(_ url: String) -> String? {
        guard let u = URL(string: url), let host = u.host() else { return nil }
        let site = host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
        let last = u.pathComponents.last { $0 != "/" }
        return last.map { "\(site)/\($0)" } ?? site
    }

    /// The pages that changed last, until the server says which.
    public func homeRecentDocuments(_ home: HomeKind) -> [String] {
        documents.values.filter { place(ofDocument: $0.id) != .personal && (home == .workspace || belongs($0, home) && place(ofDocument: $0.id) != .workspace) }
            .sorted { ($0.updatedAt, $0.id) > ($1.updatedAt, $1.id) }.prefix(8).map(\.id)
    }

    /// What to offer for the text in the "Pin something" field: the best few of each kind, only
    /// what can be pinned here. With no text, the pages that changed last.
    public func homePinSuggestions(_ query: String, home: HomeKind, limit: Int = 8) -> [HomePin] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        var out: [HomePin] = []
        func offer(_ pins: [HomePin], most: Int) {
            var n = 0
            for p in pins where n < most && out.count < limit && !out.contains(p) && homePinTrouble(p, home: home) == nil { out.append(p); n += 1 }
        }
        if q.isEmpty {
            offer(documents.values.sorted { ($0.updatedAt, $0.id) > ($1.updatedAt, $1.id) }.prefix(100).map { .document($0.id) }, most: limit)
            return out
        }
        if let named = homePin(from: q) { offer([named], most: 1) }
        if case .link? = out.first { return out }
        offer(searchDocuments(q, limit: 20).map { .document($0.id) }, most: 3)
        offer(searchProjects(q, limit: 20).map { .project($0.id) }, most: 2)
        offer(searchViews(q, limit: 20).map { .view($0.id) }, most: 2)
        offer(search(q, limit: 20).map { .issue($0.id) }, most: 4)
        return out
    }
}
