import Foundation

// Team home and workspace home (NAV-05, NAV-06, NAV-07, NAV-13, DOC-02, DOC-03): pinned pages and
// links in sections, a team's members and documents (groupable by cycle), and a cycle's pages and
// links (CYC-23). The server owns the rules (server/src/team_home.rs); these types decode its rows.

/// Which home a section or resource is on.
public enum HomeKind: Hashable, Sendable {
    case workspace
    case team(String)
    /// A cycle's links (shown on the cycle, not on the team home).
    case cycle(String)

    public var teamId: String? { if case .team(let t) = self { t } else { nil } }
}

/// A named group on a home.
public struct HomeSection: Record {
    public static let entity = "home_sections"
    public let id: String
    public var teamId: String?
    public var name: String
    public var sortOrder: Double
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.teamId = row["team_id"]?.string
        self.name = name
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }

    public var home: HomeKind { teamId.map(HomeKind.team) ?? .workspace }
}

/// A page, an issue, a project, a view or a link on a home, maybe pinned, maybe in a section.
public struct HomeResource: Record {
    public static let entity = "home_resources"
    public let id: String
    public var teamId: String?
    public var cycleId: String?
    public var sectionId: String?
    public var documentId: String?
    public var issueId: String?
    public var projectId: String?
    public var viewId: String?
    public var url: String?
    public var label: String?
    public var pinned: Bool
    public var pinOrder: Double?
    public var sortOrder: Double
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string else { return nil }
        self.id = id
        self.teamId = row["team_id"]?.string
        self.cycleId = row["cycle_id"]?.string
        self.sectionId = row["section_id"]?.string
        self.documentId = row["document_id"]?.string
        self.issueId = row["issue_id"]?.string
        self.projectId = row["project_id"]?.string
        self.viewId = row["view_id"]?.string
        self.url = row["url"]?.string
        self.label = row["label"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.pinned = row["pinned"]?.bool ?? (row["pinned"]?.double == 1)
        self.pinOrder = row["pin_order"]?.double
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }

    public var home: HomeKind {
        if let c = cycleId { return .cycle(c) }
        return teamId.map(HomeKind.team) ?? .workspace
    }

    /// What it points at.
    public var pin: HomePin? {
        if let documentId { return .document(documentId) }
        if let issueId { return .issue(issueId) }
        if let projectId { return .project(projectId) }
        if let viewId { return .view(viewId) }
        return url.map(HomePin.link)
    }
}

/// Where an editor is when `[[` › New page is chosen (`Workspace.linkedPagePlace`).
public enum LinkedPageContext: Hashable, Sendable {
    case document(String)
    case issue(String)
    case project(String)
    case initiative(String)
    case team(String)
    case workspace
    case elsewhere
}

/// The page header's breadcrumb.
public enum HeaderCrumbs {
    /// The "Team ›" crumb before a page's title, if any: a team's pages have one, but its home
    /// is the team itself and shows its name once (it read "Tangent Core › Tangent Core").
    public static func teamCrumb(teamName: String?, isTeamHome: Bool) -> String? { isTeamHome ? nil : teamName }

    /// An open issue's crumbs: its own team, then the page it was opened from only when that
    /// page belongs to the same team. A page of another team, or of no
    /// team (My issues, Inbox, a project, Settings › Asks), gives way to the issue's team, and a
    /// page that is the team itself (its home) is not repeated.
    public struct IssueTrail: Equatable, Sendable {
        public var teamId: String
        /// The originating page's title, kept as a crumb between the team and the issue.
        public var page: String?
    }

    public static func issueTrail(issueTeamId: String, teamName: String, pageTeamId: String?, pageTitle: String) -> IssueTrail {
        let samePage = pageTeamId == issueTeamId && pageTitle != teamName && !pageTitle.isEmpty
        return IssueTrail(teamId: issueTeamId, page: samePage ? pageTitle : nil)
    }
}

/// A group of the team Documents tab.
public struct TeamDocumentGroup: Hashable, Sendable {
    public var title: String
    public var cycleId: String?
    public var documents: [Document]
}

extension Workspace {
    public var homeSectionsById: [String: HomeSection] {
        indexed("home_sections", on: [HomeSection.entity]) { rawRows(HomeSection.entity).compactMapValues(HomeSection.init(row:)) }
    }

    public var homeResources: [String: HomeResource] {
        indexed("home_resources", on: [HomeResource.entity]) { rawRows(HomeResource.entity).compactMapValues(HomeResource.init(row:)) }
    }

    /// Every resource of a home, in its order (pinned or not).
    public func homeResources(home: HomeKind) -> [HomeResource] {
        homeResources.values.filter { $0.home == home && visible($0) }
            .sorted { ($0.sortOrder, $0.createdAt, $0.id) < ($1.sortOrder, $1.createdAt, $1.id) }
    }

    /// What this replica does not have (private to others) or what is in the trash is not shown.
    private func visible(_ r: HomeResource) -> Bool {
        switch r.pin {
        case .document(let id): documents[id] != nil
        case .issue(let id): issues[id].map { $0.trashedAt == nil } ?? false
        case .project(let id): projects[id].map { $0.deletedAt == nil } ?? false
        case .view(let id): views[id] != nil
        case .link: true
        case nil: false
        }
    }

    /// The pinned strip of a home, in pin order.
    public func pinnedResources(home: HomeKind) -> [HomeResource] {
        homeResources(home: home).filter(\.pinned).sorted { ($0.pinOrder ?? 0, $0.sortOrder) < ($1.pinOrder ?? 0, $1.sortOrder) }
    }

    public func homeSections(home: HomeKind) -> [HomeSection] {
        homeSectionsById.values.filter { $0.home == home }.sorted { ($0.sortOrder, $0.createdAt, $0.id) < ($1.sortOrder, $1.createdAt, $1.id) }
    }

    /// A section's resources, or (nil) those in no section.
    public func resources(home: HomeKind, section: String?) -> [HomeResource] {
        homeResources(home: home).filter { $0.sectionId == section }
    }

    /// What a section (or, nil, the loose list) lists under the pinned strip: its resources
    /// that are not pinned. A pinned item shows once, in the pinned strip.
    public func homeListItems(home: HomeKind, section: String?) -> [HomeResource] {
        resources(home: home, section: section).filter { !$0.pinned }
    }

    /// What a resource shows: its page's live title, or the link's label.
    public func homeTitle(_ r: HomeResource) -> String {
        switch r.pin {
        case .document(let id): documents[id]?.title ?? "Untitled page"
        case .issue(let id): issues[id]?.title ?? "Issue"
        case .project(let id): projects[id]?.name ?? "Project"
        case .view(let id): views[id]?.name ?? "View"
        case .link, nil: r.label ?? r.url ?? ""
        }
    }

    /// Whether I may change a home: a team's home is its audience's; the workspace home everyone's but guests'.
    public func canEditHome(_ home: HomeKind) -> Bool {
        guard let me else { return false }
        switch home {
        case .workspace: return !me.isGuest
        case .team(let t): return !me.isGuest || myTeamIds.contains(t)
        case .cycle(let c): return cycles[c].map { $0.archivedAt == nil && (!me.isGuest || myTeamIds.contains($0.teamId)) } ?? false
        }
    }

    /// Pages that may go on a home and are not on it yet: every page all members see for the
    /// workspace home; the team's, its projects', its issues' and the workspace's for a team home.
    public func homeDocumentCandidates(home: HomeKind) -> [Document] {
        let present = Set(homeResources(home: home).compactMap(\.documentId))
        return documents.values.filter { $0.parentId == nil && !present.contains($0.id) && belongs($0, home) }
            .sorted { ($0.sortOrder, $0.id) < ($1.sortOrder, $1.id) }
    }

    /// Whether a page goes on a home (`page_belongs` on the server).
    func belongs(_ d: Document, _ home: HomeKind) -> Bool {
        func everyone(_ team: String) -> Bool { teams[team]?.isPrivate == false }
        return switch (place(ofDocument: d.id), home) {
        case (.workspace, .workspace), (.workspace, .team): true
        case (.team(let t), .team(let h)): t == h
        case (.project(let p), .team(let h)): projects[p]?.teamIds.contains(h) ?? false
        case (.issue(let i), .team(let h)): issues[i]?.teamId == h
        case (.team(let t), .workspace): everyone(t)
        case (.project(let p), .workspace): projects[p].map { $0.teamIds.isEmpty || $0.teamIds.contains(where: everyone) } ?? false
        case (.issue(let i), .workspace): issues[i].map { everyone($0.teamId) } ?? false
        case (.initiative(let i), .workspace): initiatives[i].map { $0.leadTeamId.map(everyone) ?? true } ?? false
        default: false
        }
    }

    private func homeFields(_ home: HomeKind) -> Row {
        switch home {
        case .workspace: [:]
        case .team(let t): ["team_id": .string(t)]
        case .cycle(let c): ["cycle_id": .string(c), "team_id": .from(cycles[c]?.teamId)]
        }
    }

    private func nextPin(_ home: HomeKind) -> Double { (pinnedResources(home: home).compactMap(\.pinOrder).max() ?? 0) + 1 }
    private func nextSort(_ home: HomeKind) -> Double { (homeResources(home: home).map(\.sortOrder).max() ?? 0) + 1 }

    @discardableResult
    public func addHomeLink(home: HomeKind, url: String, label: String? = nil, section: String? = nil, pinned: Bool = false) -> String {
        if case .cycle(let cycle) = home, cycles[cycle]?.archivedAt != nil { return "" }
        let id = makeId()
        var data = homeFields(home)
        data["url"] = .string(url.trimmingCharacters(in: .whitespacesAndNewlines))
        if let label, !label.trimmingCharacters(in: .whitespaces).isEmpty { data["label"] = .string(label) }
        if let section { data["section_id"] = .string(section) }
        data["sort_order"] = .number(nextSort(home))
        if pinned { data["pinned"] = .bool(true); data["pin_order"] = .number(nextPin(home)) }
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: HomeResource.entity, id: id, ["created_at": stamp])
        return id
    }

    /// Puts a page on a home; nil when the page does not belong there or is already on it.
    @discardableResult
    public func addHomeDocument(home: HomeKind, documentId: String, section: String? = nil, pinned: Bool = false) -> String? {
        guard home.teamId != nil || home == .workspace, homeDocumentCandidates(home: home).contains(where: { $0.id == documentId }) else { return nil }
        let id = makeId()
        var data = homeFields(home)
        data["document_id"] = .string(documentId)
        if let section { data["section_id"] = .string(section) }
        data["sort_order"] = .number(nextSort(home))
        if pinned { data["pinned"] = .bool(true); data["pin_order"] = .number(nextPin(home)) }
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: HomeResource.entity, id: id, ["created_at": stamp])
        return id
    }

    /// Pins an issue, a project or a view.
    func addHomeThing(home: HomeKind, field: String, _ target: String) -> String {
        let id = makeId()
        var data = homeFields(home)
        data[field] = .string(target)
        data["sort_order"] = .number(nextSort(home))
        data["pinned"] = .bool(true)
        data["pin_order"] = .number(nextPin(home))
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: HomeResource.entity, id: id, ["created_at": stamp])
        return id
    }

    /// Pins (last among the pins) or unpins a resource.
    public func setHomePinned(_ id: String, _ on: Bool) {
        guard let r = homeResources[id], r.pinned != on else { return }
        let data: Row = on ? ["pinned": .bool(true), "pin_order": .number(nextPin(r.home))] : ["pinned": .bool(false), "pin_order": .null]
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "update", data: data)])
    }

    /// Moves a pin to `index` of the pinned strip: its order lands between its new neighbours.
    public func movePin(_ id: String, to index: Int) {
        guard let r = homeResources[id], r.pinned else { return }
        let rest = pinnedResources(home: r.home).filter { $0.id != id }
        let order = Self.order(at: index, among: rest.map { $0.pinOrder ?? 0 })
        guard order != r.pinOrder else { return }
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "update", data: ["pin_order": .number(order)])])
    }

    /// The order value that puts an item at `index` of a list whose other items (in order)
    /// have `orders`: between its new neighbours, one past the last, or one before the first.
    nonisolated static func order(at index: Int, among orders: [Double]) -> Double {
        let i = max(0, min(index, orders.count))
        let before = i > 0 ? orders[i - 1] : nil
        let after = i < orders.count ? orders[i] : nil
        return switch (before, after) {
        case let (b?, a?): (b + a) / 2
        case let (b?, nil): b + 1
        case let (nil, a?): a - 1
        case (nil, nil): 1
        }
    }

    /// Drag a section to `index` among its home's sections (writes `sort_order`).
    public func moveHomeSection(_ id: String, to index: Int) {
        guard let s = homeSectionsById[id] else { return }
        let all = homeSections(home: s.home)
        if all.firstIndex(where: { $0.id == id }) == max(0, min(index, all.count - 1)) { return }  // already there
        let rest = all.filter { $0.id != id }
        let order = Self.order(at: index, among: rest.map(\.sortOrder))
        guard order != s.sortOrder else { return }
        submit([Mutation(entity: HomeSection.entity, id: id, kind: "update", data: ["sort_order": .number(order)])])
    }

    /// Drag a resource to `index` of a section's list (nil: the loose list), moving it into that
    /// section when it came from another. Writes `sort_order` (and `section_id`) in one update.
    public func moveHomeResource(_ id: String, toSection section: String?, at index: Int) {
        guard let r = homeResources[id] else { return }
        let list = homeListItems(home: r.home, section: section)
        if r.sectionId == section, list.firstIndex(where: { $0.id == id }) == max(0, min(index, list.count - 1)) { return }  // already there
        let rest = list.filter { $0.id != id }
        let order = Self.order(at: index, among: rest.map(\.sortOrder))
        var data: Row = [:]
        if order != r.sortOrder { data["sort_order"] = .number(order) }
        if r.sectionId != section { data["section_id"] = .from(section) }
        guard !data.isEmpty else { return }
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "update", data: data)])
    }

    public func moveHomeResource(_ id: String, toSection section: String?) {
        guard let r = homeResources[id], r.sectionId != section else { return }
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "update", data: ["section_id": .from(section)])])
    }

    public func renameHomeLink(_ id: String, label: String) {
        guard let r = homeResources[id], r.url != nil else { return }
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "update", data: ["label": .string(label)])])
    }

    public func deleteHomeResource(_ id: String) {
        guard let resource = homeResources[id] else { return }
        if let cycle = resource.cycleId, cycles[cycle]?.archivedAt != nil { return }
        submit([Mutation(entity: HomeResource.entity, id: id, kind: "delete")])
    }

    @discardableResult
    public func addHomeSection(home: HomeKind, name: String) -> String {
        let id = makeId()
        var data: Row = ["name": .string(name), "sort_order": .number((homeSections(home: home).map(\.sortOrder).max() ?? 0) + 1)]
        if let t = home.teamId { data["team_id"] = .string(t) }
        submit([Mutation(entity: HomeSection.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: HomeSection.entity, id: id, ["created_at": stamp])
        return id
    }

    public func renameHomeSection(_ id: String, _ name: String) {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let s = homeSectionsById[id], !n.isEmpty, n != s.name else { return }
        submit([Mutation(entity: HomeSection.entity, id: id, kind: "update", data: ["name": .string(n)])])
    }

    /// Deletes a section; its resources stay on the home, outside any section.
    public func deleteHomeSection(_ id: String) {
        guard homeSectionsById[id] != nil else { return }
        submit([Mutation(entity: HomeSection.entity, id: id, kind: "delete")])
    }

    // MARK: Members and documents tabs

    /// The team's members (NAV-06), by name, active people only.
    public func homeMembers(team teamId: String) -> [User] {
        members(of: teamId).filter { $0.active }
    }

    /// The team's own pages (NAV-07): top pages living in the team, in page order.
    public func teamDocuments(_ teamId: String) -> [Document] {
        documents(at: .team(teamId))
    }

    /// The team's pages, as one group or grouped by cycle (CYC-23): newest cycle first, then pages
    /// in no cycle.
    public func teamDocumentGroups(_ teamId: String, byCycle: Bool) -> [TeamDocumentGroup] {
        let docs = teamDocuments(teamId)
        guard byCycle else { return docs.isEmpty ? [] : [TeamDocumentGroup(title: "All documents", cycleId: nil, documents: docs)] }
        let byId = Dictionary(grouping: docs) { $0.cycleId.flatMap { cycles[$0] != nil ? $0 : nil } ?? "" }
        var out: [TeamDocumentGroup] = byId.keys.filter { !$0.isEmpty }.compactMap { cycles[$0] }
            .sorted { $0.startsAt > $1.startsAt }
            .map { TeamDocumentGroup(title: $0.displayName, cycleId: $0.id, documents: byId[$0.id] ?? []) }
        if let loose = byId[""], !loose.isEmpty { out.append(TeamDocumentGroup(title: "No cycle", cycleId: nil, documents: loose)) }
        return out
    }

    /// A cycle's pages (CYC-23).
    public func documents(ofCycle cycleId: String) -> [Document] {
        documents.values.filter { $0.cycleId == cycleId && $0.parentId == nil }.sorted { ($0.sortOrder, $0.id) < ($1.sortOrder, $1.id) }
    }

    /// Attaches a team page to one of its team's cycles, or detaches it (nil).
    public func setDocumentCycle(_ id: String, cycleId: String?) {
        guard let d = documents[id], d.cycleId != cycleId else { return }
        if let c = cycleId { guard case .team(let t) = d.place, d.parentId == nil, cycles[c]?.teamId == t, cycles[c]?.archivedAt == nil else { return } }
        updateDocument(id, ["cycle_id": .from(cycleId)])
    }

    /// Creates a page attached to a cycle, in the cycle's team.
    @discardableResult
    public func createCycleDocument(cycleId: String, title: String) -> String? {
        guard let c = cycles[cycleId], c.archivedAt == nil, let id = createDocument(title: title, place: .team(c.teamId)) else { return nil }
        updateDocument(id, ["cycle_id": .string(cycleId)])
        return id
    }

    @discardableResult
    public func addCycleLink(cycleId: String, url: String, label: String? = nil) -> String {
        addHomeLink(home: .cycle(cycleId), url: url, label: label)
    }

    // MARK: [[ links (EDIT-23)

    /// A page made from `[[title` in an editor: it lives where the page being edited lives (`near`),
    /// else it is private.
    @discardableResult
    public func createLinkedPage(title: String, near documentId: String?) -> String? {
        createLinkedPage(title: title, in: documentId.map(LinkedPageContext.document) ?? .elsewhere)
    }

    /// `[[` › New page wherever the editor is: the page is made where you are.
    @discardableResult
    public func createLinkedPage(title: String, in context: LinkedPageContext) -> String? {
        createDocument(title: title, place: linkedPagePlace(context))
    }

    /// Where `[[` › New page puts the page:
    /// - on a page: beside it (its place);
    /// - in an issue (its description or a comment): in the issue's team, so everyone who can see
    ///   the issue can open the link (never a private page inside a shared issue);
    /// - on a project, an initiative or a team (home, list, update): there;
    /// - anywhere else: private.
    /// A place I can't see falls back to private.
    public func linkedPagePlace(_ context: LinkedPageContext) -> DocumentPlace {
        let place: DocumentPlace = switch context {
        case .document(let id): self.place(ofDocument: id)
        case .issue(let id): issues[id].map { .team($0.teamId) } ?? .personal
        case .project(let id): .project(id)
        case .initiative(let id): .initiative(id)
        case .team(let id): .team(id)
        case .workspace: .workspace
        case .elsewhere: .personal
        }
        return place == .personal || seesPlace(place) ? place : .personal
    }
}

extension MarkdownEditing {
    /// The `[[query` being typed at the caret: two opening brackets with no closing bracket or
    /// line break after them. The query may be empty.
    public static func pageLinkQuery(_ text: String, caret: Int) -> (range: NSRange, query: String)? {
        let ns = text as NSString
        guard caret <= ns.length, caret >= 2 else { return nil }
        var i = caret - 1
        while i >= 1, caret - i <= 80 {
            let c = ns.character(at: i)
            if c == 0x0A || c == 0x5D /* ] */ { return nil }
            if c == 0x5B /* [ */ && ns.character(at: i - 1) == 0x5B {
                let start = i - 1
                let q = ns.substring(with: NSRange(location: i + 1, length: caret - i - 1))
                if q.contains("[") { return nil }
                return (NSRange(location: start, length: caret - start), q)
            }
            i -= 1
        }
        return nil
    }
}
