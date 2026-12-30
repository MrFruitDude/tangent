import Foundation
import Observation

/// What the UI reads from. All reads are synchronous dictionary lookups; writes apply instantly
/// (optimistically) and queue in the outbox for the sync engine.
///
/// The server has the only full copy. Here are the rows lists, boards and counts need; an
/// issue's or page's text, comments and agent activity are in memory only while it is open
/// (`Workspace+Details.swift`). Check `hasDetail` before you show their absence as a fact.
@MainActor
@Observable
public final class Workspace {
    public private(set) var users: [String: User] = [:]
    public private(set) var teams: [String: Team] = [:]
    public private(set) var states: [String: WorkflowState] = [:]
    public private(set) var labels: [String: Label] = [:]
    public private(set) var issues: [String: Issue] = [:]
    public private(set) var comments: [String: Comment] = [:]
    public private(set) var cycles: [String: Cycle] = [:]
    public private(set) var projects: [String: Project] = [:]
    public private(set) var views: [String: SavedView] = [:]
    public private(set) var subscriptions: [String: IssueSubscription] = [:]
    /// Only this user's notifications ever reach the device.
    public private(set) var notifications: [String: InboxNotification] = [:]
    public private(set) var attachments: [String: Attachment] = [:]
    public private(set) var githubInstallations: [String: GitHubInstallation] = [:]
    public private(set) var relations: [String: IssueRelation] = [:]
    public private(set) var milestones: [String: Milestone] = [:]
    public private(set) var projectLinks: [String: ProjectLink] = [:]
    public private(set) var projectLabels: [String: ProjectLabel] = [:]
    /// Project statuses (the workspace's and teams' own sets) and project dependencies (`ProjectTaxonomy.swift`).
    public private(set) var projectStatuses: [String: ProjectStatusDef] = [:]
    public private(set) var projectRelations: [String: ProjectRelation] = [:]
    /// Only this user's favorites and thread subscriptions ever reach the device.
    public private(set) var favorites: [String: Favorite] = [:]
    public private(set) var threadSubscriptions: [String: ThreadSubscription] = [:]
    /// My personal settings that follow me to every device (`Workspace+Hierarchy.swift`).
    public private(set) var userPreferences: [String: UserPreference] = [:]
    /// My preferences row (`Workspace+Account.swift`; only mine reaches the device).
    public private(set) var userSettings: [String: UserSettings] = [:]
    public private(set) var teamMembers: [String: TeamMember] = [:]
    /// Daily progress of each cycle, recorded by the server.
    public private(set) var cycleSnapshots: [String: CycleSnapshot] = [:]
    /// Project status reports, who follows which project, and emoji reactions (`Workspace+Updates.swift`).
    public private(set) var projectUpdates: [String: ProjectUpdate] = [:]
    public private(set) var projectSubscriptions: [String: ProjectSubscription] = [:]
    public private(set) var reactions: [String: Reaction] = [:]
    /// The profiles people's agents made for themselves (`AgentIdentity.swift`).
    public private(set) var agentIdentities: [String: AgentIdentity] = [:]
    /// The teams those agents work in (`AgentTeams.swift`).
    public private(set) var agentTeams: [String: AgentTeam] = [:]
    /// The workspace's own emoji (`Workspace+Comments.swift`).
    public private(set) var customEmoji: [String: CustomEmoji] = [:]
    /// Issue templates (`Workspace+Templates.swift`) and my drafts (only mine reach the device).
    public private(set) var templates: [String: IssueTemplate] = [:]
    public private(set) var drafts: [String: Draft] = [:]
    /// My reminders (`Workspace+Inbox.swift`; only mine reach the device).
    public private(set) var reminders: [String: Reminder] = [:]
    /// Initiatives, the projects each tracks, and their updates (`Workspace+Initiatives.swift`).
    public private(set) var initiatives: [String: Initiative] = [:]
    public private(set) var inactiveInitiatives: [String: Initiative] = [:]
    public private(set) var initiativeProjects: [String: InitiativeProject] = [:]
    public private(set) var initiativeUpdates: [String: InitiativeUpdate] = [:]
    /// Issues in the trash, kept apart so no list, board or search shows them, and recurring
    /// series (`Workspace+Lifecycle.swift`).
    public private(set) var trashedIssues: [String: Issue] = [:]
    public private(set) var recurringIssues: [String: RecurringIssue] = [:]
    /// App-wide undo (⌘Z, shake on iOS): the inverse of recent deletes, moves, archives and
    /// property edits, newest last (`Workspace+Lifecycle.swift`).
    public internal(set) var undoStack: [UndoEntry] = []
    /// How many undoable actions were ever recorded: it only grows, past the stack's limit too.
    public internal(set) var undoMark = 0
    /// Views I follow, and display options: mine and the workspace defaults (`SavedViews.swift`).
    public private(set) var viewSubscriptions: [String: ViewSubscription] = [:]
    public private(set) var viewPreferences: [String: ViewPreference] = [:]
    /// Pages I can see, who they are shared with, and who follows them (`Workspace+Documents.swift`).
    public private(set) var documents: [String: Document] = [:]
    public private(set) var documentShares: [String: DocumentShare] = [:]
    public private(set) var documentSubscriptions: [String: DocumentSubscription] = [:]
    /// The workspace's own settings row (`WorkspaceSettings.swift`).
    public private(set) var info: WorkspaceInfo?

    /// Bumps on every change. Views that build derived lists key their caches on it.
    public private(set) var revision = 0 {
        didSet { NotificationCenter.default.post(name: Workspace.didChange, object: self) }
    }
    /// Posted after every change to the replica (`revision`), for views outside SwiftUI's
    /// observation, such as editors drawing mention chips with live titles.
    public static let didChange = Notification.Name("TangentWorkspaceDidChange")
    func bumpRevision() { revision &+= 1 }
    /// Bumps when users, teams, states, labels, cycles or projects change (things row rendering depends on).
    public private(set) var metaRevision = 0
    /// Whether the rows here have every field this server's rows have. False until the server has
    /// said so, and while they are fetched again after it was updated. Until then a field that is
    /// nil is not known: show a quiet placeholder, not "none" and not "your server is too old".
    public internal(set) var rowsAreCurrent = false
    public var meId: String?
    public var lastError: String?
    /// The workspace's initiatives switch (`GET /api/workspace/initiatives`), which the apps set
    /// when they read it. The update feed leaves initiative updates out while it is off.
    public var initiativesEnabled = true

    /// Changes only when a server write can invalidate a loaded archive page.
    public private(set) var archiveRevision = 0
    @ObservationIgnored private var archiveReaders: [String: Set<UUID>] = [:]
    /// Rows of the entities that have no typed table above.
    @ObservationIgnored private var loose: [String: [String: Row]] = [:]
    /// Typed rows changed here that the server has not answered yet, as shown (nil: deleted
    /// here). Every other typed row is read from the store when its fields are needed.
    @ObservationIgnored private var edited: [String: [String: Row?]] = [:]
    /// Counts changes per entity, so a derived table is rebuilt only when its rows changed.
    @ObservationIgnored private var changes: [String: Int] = [:]
    /// Details (`Workspace+Details.swift`): on this disk; in memory, by when they were last
    /// used; who needs them; being fetched, with what arrived meanwhile; and why one failed.
    @ObservationIgnored var cached: [String: LocalStore.Detail] = [:]
    @ObservationIgnored var resident: [String: Double] = [:]
    @ObservationIgnored var holders: [String: Set<UUID>] = [:]
    @ObservationIgnored var fetching: [String: Fetch] = [:]
    @ObservationIgnored var failures: [String: String] = [:]
    @ObservationIgnored var onNeedDetail: ((DetailRef) -> Void)?
    /// Comments that just arrived for issues that are not on this device: an alert quotes them.
    @ObservationIgnored var passing: [Comment] = []
    /// Moves when a detail arrives, leaves or fails.
    public internal(set) var detailRevision = 0
    /// Ops that arrive while a bootstrap is on its way: the bootstrap may be older than they are.
    @ObservationIgnored var duringBootstrap: [Op]?
    /// What the server found for a search (`Workspace+Search.swift`).
    @ObservationIgnored var textMatches: [TextQuery: TextMatches] = [:]
    @ObservationIgnored var onNeedText: ((TextQuery) -> Void)?
    /// Moves when the server's answer to a search arrives.
    public internal(set) var textRevision = 0
    @ObservationIgnored let store: LocalStore
    @ObservationIgnored var onLocalMutation: (() -> Void)?
    /// Full-text issue search and this device's recents (`Workspace+Search.swift`).
    @ObservationIgnored let searchIndex = SearchIndex()
    public let recents: SearchRecents

    public init(store: LocalStore) {
        self.store = store
        recents = SearchRecents(store: store)
        meId = store.meta("me_id").flatMap { $0.isEmpty ? nil : $0 }
        cached = store.lean ? store.details() : [:]
        store.eachRow { entity, row in if let id = row["id"]?.string { fill(entity, id, row) } }
        overlayOutbox()
        revision += 1
    }

    public var me: User? { meId.flatMap { users[$0] } }
    public var lastSeq: Int { Int(store.meta("last_seq") ?? "0") ?? 0 }
    public var pendingCount: Int { store.outboxCount() }

    /// Whether a change to this row still waits in the outbox (not yet accepted or refused).
    public func isPending(_ entity: String, _ id: String) -> Bool {
        store.outbox().contains { $0.entity == entity && $0.id == id }
    }
    public var isEmpty: Bool { teams.isEmpty }

    // MARK: Applying server data

    /// Replace every row with a server bootstrap. Unsent edits stay and show on top.
    public func replaceAll(entities: [String: [Row]], seq: Int) {
        replaceAll(lean: false, seq: seq) { put in for (entity, rows) in entities { for row in rows { put(entity, row) } } }
    }

    func replaceAll(lean: Bool, seq: Int, details: [DetailReply] = [], rows: (_ put: (String, Row) -> Void) -> Void) {
        archiveReaders.removeAll()
        archiveRevision &+= 1
        loose = [:]; edited = [:]; changes = [:]; indexCache = [:]
        cached = [:]; resident = [:]; failures = [:]; passing = []; textMatches = [:]
        users = [:]; teams = [:]; states = [:]; labels = [:]; issues = [:]; comments = [:]
        cycles = [:]; projects = [:]; views = [:]; subscriptions = [:]; notifications = [:]; attachments = [:]; githubInstallations = [:]
        projectStatuses = [:]; projectRelations = [:]
        relations = [:]; milestones = [:]; projectLinks = [:]; projectLabels = [:]; favorites = [:]; threadSubscriptions = [:]; teamMembers = [:]; cycleSnapshots = [:]
        userPreferences = [:]; projectUpdates = [:]; projectSubscriptions = [:]; reactions = [:]; customEmoji = [:]; agentIdentities = [:]; agentTeams = [:]
        userPreferences = [:]; userSettings = [:]
        templates = [:]; drafts = [:]; reminders = [:]
        initiatives = [:]; inactiveInitiatives = [:]; initiativeProjects = [:]; initiativeUpdates = [:]
        trashedIssues = [:]; recurringIssues = [:]
        viewSubscriptions = [:]; viewPreferences = [:]
        documents = [:]; documentShares = [:]; documentSubscriptions = [:]
        info = nil
        store.transaction {
            store.startOver(lean: lean)
            rows { entity, row in
                guard let id = row["id"]?.string else { return }
                store.put(entity: entity, id: id, row: row)
                fill(entity, id, row)
            }
            store.setMeta("last_seq", String(seq))
        }
        lastSeqCache = seq
        // An answer read before this moment missed what happened in between: it is fetched again.
        for key in fetching.keys { fetching[key]!.since = max(fetching[key]!.since, seq) }
        for reply in details { _ = takeDetails(reply) }
        overlayOutbox()
        store.shrink()
        revision += 1
        detailRevision += 1
        // A live socket may have moved past the moment this bootstrap was read.
        if let late = duringBootstrap?.filter({ $0.seq > seq }) {
            duringBootstrap = nil
            apply(ops: late)
        }
    }

    /// Apply authoritative ops from the server, in seq order.
    /// Only the ordered stream (`advance: true`) moves `last_seq`; ops echoed in a mutate
    /// response are applied for speed but may arrive ahead of other clients' ops. `acknowledged`
    /// names the rows ("entity/id") that the acknowledged edits of a mutate response wrote.
    public func apply(ops: [Op], advance: Bool = true, acknowledged: Set<String> = []) {
        guard !ops.isEmpty else { return }
        if advance { duringBootstrap?.append(contentsOf: ops) }
        let pending = store.outbox()
        var touched = Set<String>()
        var fresh: [InboxNotification] = []
        store.transaction {
            // Either way, never apply an op the ordered stream has already passed: it would
            // overwrite newer state that came from another device.
            for op in ops where op.seq > lastSeqCache {
                if op.entity == Issue.entity && (op.data?["archive_ref"]?.bool == true || (issues[op.id]?.archivedAt != nil && current(op.entity, op.id)?["archive_ref"]?.bool == true)) {
                    archiveReaders.removeValue(forKey: op.id)
                    archiveRevision &+= 1
                }
                if op.entity == InboxNotification.entity, op.kind != "delete", let data = op.data, notifications[op.id] == nil,
                   let n = InboxNotification(row: data), n.userId == meId, n.readAt == nil, n.deletedAt == nil {
                    fresh.append(n)
                }
                take(op)
                touched.insert(op.entity + "/" + op.id)
                if advance { lastSeqCache = op.seq }
            }
            if advance { store.setMeta("last_seq", String(lastSeqCache)) }
            // An acknowledged edit whose ops the stream already delivered (while the edit was
            // still pending, so it was laid back on top): the server may have rewritten it
            // (a renumbered cycle), so show the stored server row again. Only the rows the
            // acknowledged edits wrote need this; other rows in memory already match the store.
            if !advance, !acknowledged.isEmpty {
                let waiting = Set(pending.map { $0.entity + "/" + $0.id })
                var reloaded = Set<String>()
                for op in ops where op.seq <= lastSeqCache {
                    let key = op.entity + "/" + op.id
                    guard acknowledged.contains(key), !waiting.contains(key), reloaded.insert(key).inserted else { continue }
                    let stored = store.row(entity: op.entity, id: op.id)
                    if op.entity == Issue.entity && stored?["archive_ref"]?.bool == true {
                        // The socket may have arrived while a local timestamp still
                        // overlaid this reference. Retry readers with the server stamp.
                        archiveReaders.removeValue(forKey: op.id)
                        archiveRevision &+= 1
                    }
                    show(op.entity, op.id, stored)
                    touched.insert(op.entity + "/" + op.id)
                }
            }
        }
        // Keep this device's not-yet-acknowledged edits on top of server rows.
        for m in pending where touched.contains(m.entity + "/" + m.id) { applyLocally(m, persist: false) }
        trimResident()
        revision += 1
        if !fresh.isEmpty { onNewNotifications?(fresh) }
    }

    /// Called with inbox items that just arrived for this user, unread, from the live op stream
    /// (never for what bootstrap loads, so opening the app doesn't replay old alerts).
    @ObservationIgnored public var onNewNotifications: (([InboxNotification]) -> Void)?

    @ObservationIgnored private lazy var lastSeqCache: Int = lastSeq

    /// Lookup tables derived from the rows, rebuilt when `revision` moves on, or, for a table
    /// made of the rows of `entities` alone, only when one of those changed.
    @ObservationIgnored private var indexCache: [String: (revision: Int, value: Any)] = [:]

    func indexed<T>(_ key: String, on entities: [String] = [], build: () -> T) -> T {
        let now = revision  // Read either way: views watch it.
        let mark = entities.isEmpty ? now : entities.reduce(0) { $0 &+ (changes[$1] ?? 0) }
        if let hit = indexCache[key], hit.revision == mark, let v = hit.value as? T { return v }
        let v = build()
        indexCache[key] = (mark, v)
        return v
    }

    /// Lets go of everything that can be worked out again (Tangent went to the background).
    public func releaseMemory() {
        indexCache = [:]
        searchIndex.clear()
        textMatches = [:]
        for owner in resident.keys where holders[owner] == nil && !hasUnsentEdits(owner) { evict(owner) }
        store.releaseMemory()
    }

    func resetSeqCache() { lastSeqCache = lastSeq }

    // MARK: Rows

    /// The entities `decode` has a table for. Their rows aren't kept as JSON in memory as well.
    private static let typedEntities: Set<String> = [
        User.entity, UserSettings.entity, Team.entity, WorkflowState.entity, Label.entity, Issue.entity, RecurringIssue.entity, Comment.entity, Cycle.entity,
        Project.entity, SavedView.entity, IssueSubscription.entity, InboxNotification.entity, Attachment.entity, GitHubInstallation.entity, IssueRelation.entity,
        Milestone.entity, ProjectLink.entity, ProjectLabel.entity, ProjectStatusDef.entity, ProjectRelation.entity, Favorite.entity, ThreadSubscription.entity,
        UserPreference.entity, TeamMember.entity, CycleSnapshot.entity, ProjectUpdate.entity, ProjectSubscription.entity, Reaction.entity, AgentIdentity.entity,
        CustomEmoji.entity, IssueTemplate.entity, Draft.entity, Reminder.entity, Initiative.entity, InitiativeProject.entity, InitiativeUpdate.entity,
        ViewSubscription.entity, ViewPreference.entity, Document.entity, DocumentShare.entity, DocumentSubscription.entity, WorkspaceInfo.entity,
        AgentTeam.entity,
    ]

    /// A row as it stands here: the server's, plus edits on their way.
    func current(_ entity: String, _ id: String) -> Row? {
        if let mine = edited[entity]?[id] { return mine }
        return Self.typedEntities.contains(entity) ? store.row(entity: entity, id: id) : loose[entity]?[id]
    }

    /// Shows a row of the index, as launch and a bootstrap do for all of them.
    private func fill(_ entity: String, _ id: String, _ row: Row) {
        if !Self.typedEntities.contains(entity) { loose[entity, default: [:]][id] = row }
        decode(entity, id, row)
    }

    /// Shows a row the store has (nil: it is gone), or with `local` a change of this device's.
    /// The parts of a detail that is not in memory stay out of it.
    func show(_ entity: String, _ id: String, _ row: Row?, local: Bool = false) {
        if Self.typedEntities.contains(entity) {
            if local { edited[entity, default: [:]].updateValue(row, forKey: id) } else { edited[entity]?.removeValue(forKey: id) }
        }
        let visible = row.flatMap { visiblePart(entity, id, $0) }
        if !Self.typedEntities.contains(entity) { loose[entity, default: [:]][id] = visible }
        changes[entity, default: 0] &+= 1
        decode(entity, id, visible)
    }

    /// Forgets a local change to a row that is not shown.
    func forgetEdit(_ entity: String, _ id: String) { edited[entity]?.removeValue(forKey: id) }

    /// Takes a child of a detail out of memory.
    func hide(_ entity: String, _ id: String) {
        loose[entity]?[id] = nil
        changes[entity, default: 0] &+= 1
        decode(entity, id, nil)
    }

    private func overlayOutbox() {
        for m in store.outbox() { applyLocally(m, persist: false) }
    }

    private func decode(_ entity: String, _ id: String, _ row: Row?) {
        if Self.metaEntities.contains(entity) { metaRevision &+= 1 }
        switch entity {
        case User.entity: users[id] = row.flatMap(User.init(row:)).map(displayed)
        case UserSettings.entity:
            userSettings[id] = row.flatMap(UserSettings.init(row:))
            for uid in users.keys { users[uid] = current(User.entity, uid).flatMap(User.init(row:)).map(displayed) }
            metaRevision &+= 1
        case Team.entity: teams[id] = row.flatMap(Team.init(row:))
        case WorkflowState.entity: states[id] = row.flatMap(WorkflowState.init(row:))
        case Label.entity: labels[id] = row.flatMap(Label.init(row:))
        case Issue.entity:
            let issue = row.flatMap(Issue.init(row:))
            let trashed = issue?.trashedAt != nil
            issues[id] = trashed ? nil : issue
            trashedIssues[id] = trashed ? issue : nil
        case RecurringIssue.entity: recurringIssues[id] = row.flatMap(RecurringIssue.init(row:))
        case Comment.entity: comments[id] = row.flatMap(Comment.init(row:))
        case Cycle.entity: cycles[id] = row.flatMap(Cycle.init(row:))
        case Project.entity: projects[id] = row.flatMap(Project.init(row:))
        case SavedView.entity: views[id] = row.flatMap(SavedView.init(row:))
        case IssueSubscription.entity: subscriptions[id] = row.flatMap(IssueSubscription.init(row:))
        case InboxNotification.entity: notifications[id] = row.flatMap(InboxNotification.init(row:))
        case Attachment.entity: attachments[id] = row.flatMap(Attachment.init(row:))
        case GitHubInstallation.entity: githubInstallations[id] = row.flatMap(GitHubInstallation.init(row:))
        case IssueRelation.entity: relations[id] = row.flatMap(IssueRelation.init(row:))
        case Milestone.entity: milestones[id] = row.flatMap(Milestone.init(row:))
        case ProjectLink.entity: projectLinks[id] = row.flatMap(ProjectLink.init(row:))
        case ProjectLabel.entity: projectLabels[id] = row.flatMap(ProjectLabel.init(row:))
        case ProjectStatusDef.entity: projectStatuses[id] = row.flatMap(ProjectStatusDef.init(row:))
        case ProjectRelation.entity: projectRelations[id] = row.flatMap(ProjectRelation.init(row:))
        case Favorite.entity: favorites[id] = row.flatMap(Favorite.init(row:))
        case ThreadSubscription.entity: threadSubscriptions[id] = row.flatMap(ThreadSubscription.init(row:))
        case UserPreference.entity: userPreferences[id] = row.flatMap(UserPreference.init(row:))
        case TeamMember.entity: teamMembers[id] = row.flatMap(TeamMember.init(row:))
        case CycleSnapshot.entity: cycleSnapshots[id] = row.flatMap(CycleSnapshot.init(row:))
        case ProjectUpdate.entity: projectUpdates[id] = row.flatMap(ProjectUpdate.init(row:))
        case ProjectSubscription.entity: projectSubscriptions[id] = row.flatMap(ProjectSubscription.init(row:))
        case Reaction.entity: reactions[id] = row.flatMap(Reaction.init(row:))
        case AgentIdentity.entity: agentIdentities[id] = row.flatMap(AgentIdentity.init(row:))
        case AgentTeam.entity: agentTeams[id] = row.flatMap(AgentTeam.init(row:))
        case CustomEmoji.entity: customEmoji[id] = row.flatMap(CustomEmoji.init(row:))
        case IssueTemplate.entity: templates[id] = row.flatMap(IssueTemplate.init(row:))
        case Draft.entity: drafts[id] = row.flatMap(Draft.init(row:))
        case Reminder.entity: reminders[id] = row.flatMap(Reminder.init(row:))
        case Initiative.entity:
            let i = row.flatMap(Initiative.init(row:))
            let active = i?.archivedAt == nil && i?.deletedAt == nil
            initiatives[id] = active ? i : nil
            inactiveInitiatives[id] = active ? nil : i
        case InitiativeProject.entity: initiativeProjects[id] = row.flatMap(InitiativeProject.init(row:))
        case InitiativeUpdate.entity: initiativeUpdates[id] = row.flatMap(InitiativeUpdate.init(row:))
        case ViewSubscription.entity: viewSubscriptions[id] = row.flatMap(ViewSubscription.init(row:))
        case ViewPreference.entity: viewPreferences[id] = row.flatMap(ViewPreference.init(row:))
        case Document.entity: documents[id] = row.flatMap(Document.init(row:))
        case DocumentShare.entity: documentShares[id] = row.flatMap(DocumentShare.init(row:))
        case DocumentSubscription.entity: documentSubscriptions[id] = row.flatMap(DocumentSubscription.init(row:))
        case WorkspaceInfo.entity: info = row.flatMap(WorkspaceInfo.init(row:))
        default: break
        }
    }

    private static let metaEntities: Set<String> = [User.entity, Team.entity, WorkflowState.entity, Label.entity, Cycle.entity, Project.entity,
                                                     Milestone.entity, ProjectLabel.entity, TeamMember.entity, IssueRelation.entity,
                                                     ProjectStatusDef.entity, ProjectRelation.entity, AgentIdentity.entity]

    /// Show server-owned fields (timestamps, owner) on a just-created row before the server's
    /// op arrives. Never sent to the server.
    func patchLocal(entity: String, id: String, _ fields: Row) {
        guard var row = current(entity, id) else { return }
        for (k, v) in fields where row[k] == nil || row[k] == .null { row[k] = v }
        show(entity, id, row, local: true)
    }

    /// The stored row as it stands locally (server row plus pending edits), for undo.
    func rawRow(_ entity: String, _ id: String) -> Row? { current(entity, id) }
    /// Every stored row of an entity the replica keeps no typed table for (`ProjectTemplates.swift`).
    func rawRows(_ entity: String) -> [String: Row] {
        assert(!Self.typedEntities.contains(entity), "\(entity) has a typed table")
        return loose[entity] ?? [:]
    }

    /// Like `patchLocal`, but replacing values: a local edit's own time (`Workspace+Templates.swift`).
    func overwriteLocal(entity: String, id: String, _ fields: Row) {
        guard var row = current(entity, id) else { return }
        for (k, v) in fields { row[k] = v }
        show(entity, id, row, local: true)
    }

    // MARK: Local mutations

    func applyLocally(_ m: Mutation, persist: Bool) {
        // Kept first: an edit that is on screen is on disk.
        if persist, ["create", "update", "delete"].contains(m.kind), m.kind != "update" || current(m.entity, m.id) != nil, !store.enqueue(m) {
            lastError = "This change could not be saved on this device. Free up some space, then try again."
        }
        switch m.kind {
        case "create":
            // Merge: if the server row already exists (its op arrived before our ack),
            // keep server-assigned fields such as the issue number.
            let known = current(m.entity, m.id)
            var row = known ?? [:]
            for (k, v) in m.data { row[k] = v }
            row["id"] = .string(m.id)
            if known == nil { beginOwnDetail(m) }
            show(m.entity, m.id, row, local: true)
        case "update":
            guard var row = current(m.entity, m.id) else { return }
            if m.entity == Issue.entity && row["archive_ref"]?.bool == true && m.data["archived_at"] == .null {
                // Never turn a reference into an editable issue with a blank body.
                // A cold restore waits for the full row in the server acknowledgment.
                guard let loaded = issues[m.id], !loaded.isArchiveReference else { return }
                row["description"] = .string(loaded.description)
                row.removeValue(forKey: "archive_ref")
            }
            for (k, v) in m.data { row[k] = v }
            show(m.entity, m.id, row, local: true)
        case "delete":
            show(m.entity, m.id, nil, local: true)
        default: return
        }
    }

    /// Applies `mutations` locally and queues them. Several written together are one batch
    /// (`Mutation.batch`): the server takes all of them or none.
    private func canUpdateIssue(_ id: String, fields: Row) -> Bool {
        guard (issues[id] ?? trashedIssues[id])?.archivedAt != nil else { return true }
        return fields.count == 1 && (fields["archived_at"] == .null || fields["trashed_at"] != nil)
    }

    /// Check the original host too. A milestone edit or link removal can carry just an ID.
    private func canWritePlanningRecord(_ m: Mutation) -> Bool {
        let keys: [String]
        switch m.entity {
        case Project.entity where projects[m.id]?.archivedAt != nil:
            if m.kind == "delete" { return projects[m.id]?.deletedAt != nil }
            if m.data.count == 1 && m.data["deleted_at"] != nil { return true }
            return m.data["archived_at"] == .null && m.data.allSatisfy { ["archived_at", "deleted_at"].contains($0.key) && $0.value == .null }
        case Initiative.entity where inactiveInitiatives[m.id] != nil:
            return m.kind == "update" && m.data.allSatisfy { ["archived_at", "deleted_at"].contains($0.key) && $0.value == .null }
        case Initiative.entity where m.data["parent_id"] != nil: keys = ["parent_id"]
        case "initiative_parents": keys = ["initiative_id", "parent_id"]
        case "initiative_updates": keys = ["initiative_id"]
        case "project_relations": keys = ["project_id", "related_project_id"]
        case "milestones", "project_updates", "views": keys = ["project_id"]
        case "project_links", "initiative_projects", "comments": keys = ["project_id", "initiative_id"]
        case "documents" where m.data["initiative_id"] != nil || m.data["project_id"] != nil: keys = ["project_id", "initiative_id"]
        case Issue.entity:
            guard let id = m.data["project_id"]?.string else { return true }
            return projects[id]?.isLive != false
        default: return true
        }
        for key in keys {
            for id in [current(m.entity, m.id)?[key]?.string, m.data[key]?.string].compactMap({ $0 }) {
                if key == "project_id" || key == "related_project_id" {
                    if projects[id]?.archivedAt != nil { return false }
                } else if inactiveInitiatives[id] != nil { return false }
            }
        }
        return true
    }

    func submit(_ mutations: [Mutation]) {
        guard mutations.allSatisfy({ canWritePlanningRecord($0) }) else { return }
        // Never leave half a compound action in the outbox when a target was archived.
        guard !mutations.contains(where: { $0.entity == Issue.entity && $0.kind == "update" && !canUpdateIssue($0.id, fields: $0.data) }) else { return }
        var mutations = selfAssigned(mutations)  // PREF-13 (Workspace+Account.swift)
        if (2...SyncEngine.maxBatch).contains(mutations.count) {
            let batch = "b-" + UUID().uuidString.lowercased()
            for i in mutations.indices { mutations[i].batch = batch }
        }
        store.transaction { for m in mutations { applyLocally(m, persist: true) } }
        revision += 1
        onLocalMutation?()
    }

    /// Default status for new issues in a team: the team's chosen default, else the first
    /// Todo-type state, else the first Backlog (see `newIssueState`).
    public func defaultState(team teamId: String) -> WorkflowState? { newIssueState(team: teamId) }

    @discardableResult
    public func createIssue(teamId: String, title: String, description: String = "", stateId: String? = nil,
                            priority: Priority = .none, assigneeId: String? = nil, labelIds: [String] = [],
                            parentId: String? = nil, cycleId: String? = nil, projectId: String? = nil,
                            milestoneId: String? = nil) -> String {
        let m = issueCreateMutation(teamId: teamId, title: title, description: description, stateId: stateId, priority: priority,
                                    assigneeId: assigneeId, labelIds: labelIds, parentId: parentId, cycleId: cycleId,
                                    projectId: projectId, milestoneId: milestoneId)
        submit([m])
        stampNewIssue(m.id)
        return m.id
    }

    /// The `create` mutation `createIssue` sends, for callers that send it in one batch with
    /// other rows (`createIssueWithRequest`). Follow `submit` with `stampNewIssue`.
    func issueCreateMutation(teamId: String, title: String, description: String = "", stateId: String? = nil,
                             priority: Priority = .none, assigneeId: String? = nil, labelIds: [String] = [],
                             parentId: String? = nil, cycleId: String? = nil, projectId: String? = nil,
                             milestoneId: String? = nil) -> Mutation {
        let id = UUID().uuidString.lowercased()
        let state = stateId ?? defaultState(team: teamId)?.id
        let maxOrder = issues.values.map(\.sortOrder).max() ?? 0
        let assigneeId = SelfAssign.newIssueAssignee(chosen: assigneeId, settings: mySettings, me: meId)  // PREF-12
        var data: Row = [
            "team_id": .string(teamId), "title": .string(title), "description": .string(description),
            "priority": .from(priority.rawValue), "label_ids": .array(labelIds.map(JSON.string)),
            "sort_order": .number(maxOrder + 1),
        ]
        if let state { data["state_id"] = .string(state) }
        if let assigneeId { data["assignee_id"] = .string(assigneeId) }
        if let parentId { data["parent_id"] = .string(parentId) }
        if let cycleId { data["cycle_id"] = .string(cycleId) }
        if let projectId { data["project_id"] = .string(projectId) }
        // A milestone needs its own project on the issue.
        if let milestoneId, let m = milestones[milestoneId], m.projectId == projectId { data["milestone_id"] = .string(milestoneId) }
        return Mutation(entity: Issue.entity, id: id, kind: "create", data: data)
    }

    /// Locally visible but server-owned fields of a just-created issue; never sent.
    func stampNewIssue(_ id: String) {
        let now = JSON.string(Dates.now())
        overwriteLocal(entity: Issue.entity, id: id, ["created_at": now, "updated_at": now, "creator_id": JSON.from(meId)])
    }

    public func updateIssues(_ ids: [String], _ fields: Row) {
        let muts = ids.filter { issues[$0] != nil && canUpdateIssue($0, fields: fields) }
            .map { Mutation(entity: Issue.entity, id: $0, kind: "update", data: fields) }
        guard !muts.isEmpty else { return }
        recordUndo(for: muts)
        submit(muts)
    }

    public func setState(_ ids: [String], _ stateId: String) { updateIssues(ids, ["state_id": .string(stateId)]) }
    public func setPriority(_ ids: [String], _ p: Priority) { updateIssues(ids, ["priority": .from(p.rawValue)]) }
    public func setAssignee(_ ids: [String], _ userId: String?) { updateIssues(ids, ["assignee_id": .from(userId)]) }

    /// On for all when any lacks it, else off; single-pick groups and team scopes are kept
    /// (`applyLabel`, Workspace+Labels.swift).
    public func toggleLabel(_ ids: [String], _ labelId: String) { applyLabel(ids, labelId) }

    /// Deleting moves issues to the trash, where they can be restored for 30 days (⌘Z undoes it).
    public func deleteIssues(_ ids: [String]) { trashIssues(ids) }

    @discardableResult
    public func addComment(issueId: String, body: String) -> String {
        let id = UUID().uuidString.lowercased()
        submit([Mutation(entity: Comment.entity, id: id, kind: "create", data: ["issue_id": .string(issueId), "body": .string(body)])])
        overwriteLocal(entity: Comment.entity, id: id, ["user_id": .from(meId), "created_at": .string(Dates.now())])
        return id
    }

    /// Only a comment's author may revise it (the server enforces the same rule).
    public func canEdit(_ c: Comment) -> Bool { c.userId != nil && c.userId == meId }

    /// The author, or a workspace admin, may delete a comment.
    public func canDelete(_ c: Comment) -> Bool { canEdit(c) || me?.isAdmin == true }

    public func editComment(_ id: String, body: String) {
        guard let c = comments[id], canEdit(c), body != c.body, !body.isEmpty else { return }
        submit([Mutation(entity: Comment.entity, id: id, kind: "update", data: ["body": .string(body)])])
        patchLocal(entity: Comment.entity, id: id, ["updated_at": .string(Dates.now())])
    }

    /// Deletes a comment; a top-level comment takes its replies with it.
    public func deleteComment(_ id: String) {
        guard let c = comments[id], canDelete(c) else { return }
        submit([Mutation(entity: Comment.entity, id: id, kind: "delete")])
    }

    // MARK: Queries

    /// Teams in use (neither retired nor deleted), by name: what every picker and menu offers.
    public var sortedTeams: [Team] { allTeamsSorted.filter(\.isActive) }
    /// Every team, retired and deleted ones too, by name: for settings screens that list or
    /// restore teams out of use, grouping existing issues, and lookups by key.
    /// A team only an issue shared with me names (`Team.sharedOnly`) is never listed.
    public var allTeamsSorted: [Team] { teams.values.filter { !$0.sharedOnly }.sorted { $0.name < $1.name } }

    /// The team a new issue starts in: the first of `preferred` still in use, else my first
    /// team in use, else the first team in use. Never a retired or deleted team.
    public func composerTeam(preferring preferred: [String?] = []) -> String? {
        for id in preferred { if let id, teams[id]?.isActive == true { return id } }
        let inUse = sortedTeams
        return (inUse.first { myTeamIds.contains($0.id) } ?? inUse.first)?.id
    }
    /// People, for pickers and mentions. System actors (GitHub, Inbound) stay in `users` for
    /// display but are left out here.
    public var sortedUsers: [User] { users.values.filter { !$0.isSystem }.sorted { $0.name < $1.name } }
    public var sortedLabels: [Label] { labels.values.sorted { $0.name < $1.name } }

    public func teamStates(_ teamId: String) -> [WorkflowState] {
        states.values.filter { $0.teamId == teamId }.sorted { ($0.type.rank, $0.position) < ($1.type.rank, $1.position) }
    }

    public func identifier(_ issue: Issue) -> String {
        let key = teams[issue.teamId]?.key ?? "?"
        return issue.number.map { "\(key)-\($0)" } ?? "\(key)-…"
    }

    public func comments(for issueId: String) -> [Comment] {
        comments.values.filter { $0.issueId == issueId }.sorted { $0.createdAt < $1.createdAt }
    }

    public func subIssues(of issueId: String) -> [Issue] {
        issues.values.filter { $0.parentId == issueId }.sorted { $0.sortOrder > $1.sortOrder }
    }

    /// The issue's children, their children and so on (not the issue itself).
    public func descendants(of issueId: String) -> Set<String> {
        var found = Set<String>(), queue = [issueId]
        while let next = queue.popLast() {
            for child in issues.values where child.parentId == next && found.insert(child.id).inserted { queue.append(child.id) }
        }
        return found
    }

    /// Issues that can become the parent of all of `ids` without making a loop.
    public func parentCandidates(for ids: [String]) -> [Issue] {
        var blocked = Set(ids)
        for id in ids { blocked.formUnion(descendants(of: id)) }
        return issues.values.filter { !blocked.contains($0.id) }
            .sorted { $0.teamId != $1.teamId ? $0.teamId < $1.teamId : ($0.number ?? 0) > ($1.number ?? 0) }
    }

    public func setParent(_ ids: [String], _ parentId: String?) {
        if let parentId, parentCandidates(for: ids).contains(where: { $0.id == parentId }) == false { return }
        updateIssues(ids, ["parent_id": .from(parentId)])
    }

    public func issues(matching filter: IssueFilter) -> [Issue] {
        issues.values.filter { filter.matches($0, in: self) }
    }

    /// Issues grouped by workflow state, in a fixed group order.
    public func groupedByState(_ filter: IssueFilter, ordering: IssueOrdering = .manual) -> [IssueGroup] {
        let matched = issues(matching: filter)
        var byState: [String: [Issue]] = [:]
        for issue in matched { byState[issue.stateId, default: []].append(issue) }
        let groupStates: [WorkflowState]
        // A parent team rolls up its sub-teams (TEAM-21): their statuses merge by name like
        // statuses across teams.
        let rolled = filter.teamId.map { teamAndSubTeams($0) } ?? []
        if let team = filter.teamId, rolled.count > 1 {
            groupStates = states.values.filter { rolled.contains($0.teamId) }
                .sorted { ($0.type.rank, $0.teamId == team ? 0 : 1, $0.position, $0.name) < ($1.type.rank, $1.teamId == team ? 0 : 1, $1.position, $1.name) }
        } else if let team = filter.teamId {
            groupStates = teamStates(team)
        } else {
            // Across teams: merge states with the same name and type into one group.
            groupStates = states.values.sorted { ($0.type.rank, $0.position, $0.name) < ($1.type.rank, $1.position, $1.name) }
        }
        var groups: [IssueGroup] = []
        var index: [String: Int] = [:]
        for state in groupStates {
            let key = filter.teamId == nil || rolled.count > 1 ? "\(state.type.rawValue)/\(state.name)" : state.id
            let items = byState[state.id] ?? []
            if let i = index[key] {
                groups[i].issues += items
            } else {
                index[key] = groups.count
                groups.append(IssueGroup(id: key, state: state, issues: items))
            }
        }
        return groups
            .filter { !$0.issues.isEmpty }
            .map { var g = $0; g.issues.sort(by: ordering.comparator); return g }
    }

    /// Issue search, best matches first (`searchIssues`, Workspace+Search.swift).
    public func search(_ query: String, limit: Int = 50) -> [Issue] {
        searchIssues(query, limit: limit).hits.map(\.issue)
    }

    /// Projects matching a query: exact name, name prefix, name contains, description contains, then fuzzy.
    public func searchProjects(_ query: String, limit: Int = 50) -> [Project] {
        Self.rank(query, projects.values.filter { $0.deletedAt == nil }, name: \.name, detail: \.description).prefix(limit).map { $0 }
    }

    /// Saved views you can see that match a query.
    public func searchViews(_ query: String, limit: Int = 50) -> [SavedView] {
        Self.rank(query, views.values, name: \.name, detail: { $0.description ?? "" }).prefix(limit).map { $0 }
    }

    static func rank<T>(_ query: String, _ items: some Sequence<T>, name: (T) -> String, detail: (T) -> String) -> [T] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return [] }
        var scored: [(Int, String, T)] = []
        for item in items {
            let n = name(item).lowercased()
            let score: Int? = n == q ? 0 : n.hasPrefix(q) ? 1 : n.contains(q) ? 2 : detail(item).lowercased().contains(q) ? 3 : Fuzzy.matches(q, n) ? 4 : nil
            if let score { scored.append((score, n, item)) }
        }
        return scored.sorted { ($0.0, $0.1) < ($1.0, $1.1) }.map(\.2)
    }
}

public struct IssueGroup: Identifiable, Hashable, Sendable {
    public let id: String
    public let state: WorkflowState
    public var issues: [Issue]
}

public struct IssueFilter: Hashable, Sendable {
    public enum Scope: Hashable, Sendable {
        case all, active, backlog, triage
        /// Archived issues only (a team's archive page); every other scope leaves them out.
        case archived
    }
    public var teamId: String?
    public var assigneeId: String?
    /// Only issues delegated to this agent (an agent's user page, `AgentSessions.swift`).
    public var delegateId: String?
    public var scope: Scope = .all
    /// Only issues this user follows.
    public var subscriberId: String?
    /// Only these issues (My issues › Activity, from the server's list).
    public var issueIds: Set<String>?
    /// Lists that show triage issues as well (My issues, search). Views otherwise leave them
    /// out (TRI-16, `Workspace.sections`).
    public var includesTriage = false
    /// An archived cycle includes the issues it retained at auto-archive.
    public var includesArchived = false
    /// A one-off list of exactly these issues (`tangent://issues?ids=…`, VIEW-13), archived
    /// ones included.
    public var onlyIssueIds: [String]?

    public init(teamId: String? = nil, assigneeId: String? = nil, scope: Scope = .all) {
        self.teamId = teamId
        self.assigneeId = assigneeId
        self.scope = scope
    }

    @MainActor
    func matches(_ issue: Issue, in ws: Workspace) -> Bool {
        if let onlyIssueIds { return onlyIssueIds.contains(issue.id) && ws.states[issue.stateId] != nil }
        if !includesArchived && (issue.archivedAt != nil) != (scope == .archived) { return false }
        // A parent team's views roll up its sub-teams' issues (TEAM-21); triage stays per team.
        if let teamId, issue.teamId != teamId, scope == .triage || !ws.teamAncestors(issue.teamId).contains(teamId) { return false }
        if let assigneeId, issue.assigneeId != assigneeId { return false }
        if let delegateId, issue.delegateId != delegateId { return false }
        if let subscriberId, !ws.isSubscribed(issue.id, userId: subscriberId) { return false }
        if let issueIds, !issueIds.contains(issue.id) { return false }
        guard let type = ws.states[issue.stateId]?.type else { return false }
        switch scope {
        case .all: return true
        case .active: return type == .started || type == .unstarted
        case .backlog: return type == .backlog
        case .triage: return type == .triage
        case .archived: return true
        }
    }
}

public enum IssueOrdering: String, CaseIterable, Sendable {
    case manual, priority, updated, created

    public var title: String {
        switch self {
        case .manual: "Manual"
        case .priority: "Priority"
        case .updated: "Last updated"
        case .created: "Created"
        }
    }

    var comparator: (Issue, Issue) -> Bool {
        switch self {
        case .manual: { $0.sortOrder > $1.sortOrder }
        case .priority: { ($0.priority.rank, -$0.sortOrder) < ($1.priority.rank, -$1.sortOrder) }
        case .updated: { $0.updatedAt > $1.updatedAt }
        case .created: { $0.createdAt > $1.createdAt }
        }
    }
}

public enum Fuzzy {
    /// True when every character of `needle` appears in order in `haystack`.
    public static func matches(_ needle: String, _ haystack: String) -> Bool {
        var it = haystack.makeIterator()
        outer: for c in needle {
            while let h = it.next() { if h == c { continue outer } }
            return false
        }
        return true
    }
}

extension Workspace {
    /// Keep the compact row in SQLite. Multiple windows can hold the same body.
    func retainArchive(_ ids: [String], reader: UUID) -> [String] {
        releaseArchive(reader: reader, keeping: Set(ids))
        var missing: [String] = []
        for id in ids {
            guard let issue = issues[id], current(Issue.entity, id)?["archive_ref"]?.bool == true else { continue }
            if issue.isArchiveReference { missing.append(id) }
            else { archiveReaders[id, default: []].insert(reader) }
        }
        return missing
    }

    @discardableResult
    func showArchive(_ rows: [Row], reader: UUID) -> Int {
        var received = 0
        for row in rows {
            guard let full = Issue(row: row), !full.isArchiveReference, full.archivedAt != nil, full.trashedAt == nil,
                  let reference = current(Issue.entity, full.id), reference["archive_ref"]?.bool == true,
                  reference["archived_at"] == row["archived_at"], reference["updated_at"] == row["updated_at"],
                  reference["team_id"] == row["team_id"], issues[full.id]?.archivedAt != nil else { continue }
            archiveReaders[full.id, default: []].insert(reader)
            issues[full.id] = full
            received += 1
        }
        if received > 0 { revision &+= 1 }
        return received
    }

    public func releaseArchive(reader: UUID) {
        releaseArchive(reader: reader, keeping: [])
    }

    private func releaseArchive(reader: UUID, keeping: Set<String>) {
        let ids = archiveReaders.compactMap { key, readers in readers.contains(reader) && !keeping.contains(key) ? key : nil }
        var changed = false
        for id in ids {
            archiveReaders[id]?.remove(reader)
            guard archiveReaders[id]?.isEmpty == true else { continue }
            archiveReaders[id] = nil
            if let row = current(Issue.entity, id), row["archive_ref"]?.bool == true {
                decode(Issue.entity, id, row)
                changed = true
            }
        }
        if changed { revision &+= 1 }
    }
}
