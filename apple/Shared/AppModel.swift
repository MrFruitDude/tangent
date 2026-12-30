import Foundation
import Observation
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

enum Destination: Hashable {
    case inbox
    case myIssues
    case team(String)              // a team's issues
    case triage(String)            // a team's triage queue
    case cycles(String)
    case projects(String?)         // nil: the whole workspace
    case views(String?)
    case search
    case cycle(String)             // one cycle's issues
    case project(String)           // a project's overview and issues
    case view(String)              // a saved view
    case newView(String?)          // making a view, for one team or the workspace (ViewEditor.swift)
    case label(String)             // issues carrying a label or any label of a group
    case settings(SettingsPage)
    case drafts                    // my saved issue drafts and unsent comments
    case initiatives               // every initiative: active, planned, completed (InitiativeViews.swift)
    case initiative(String)        // one initiative's overview and updates
    case archive(String)           // a team's archived and deleted issues, past cycles, closed projects
    case issueList(String)         // a one-off list of these issue ids, comma-separated (`tangent://issues?ids=…`)
    case user(String)              // a person's profile: the issues assigned to them
    case documents                 // my pages, pages shared with me, workspace pages (DocumentViews.swift)
    case document(String)          // one page: its editor, sub-pages and comments
    case automations(String?)      // automations of the workspace (nil) or one team (AutomationViews.swift)
    case automation(String)        // one automation: its editor and run history
    case customers                 // every customer, with search (CustomerViews.swift)
    case customer(String)          // one customer's page: the issues and projects it asked for
    case releases                  // every release pipeline (ReleaseViews.swift)
    case pipeline(String)          // one pipeline: its releases and changelog
    case release(String)           // one release: its properties, notes and issues
    case teamHome(String)          // a team's home: overview, documents, members (TeamHomeViews.swift)
    case home                      // the workspace home: pinned pages and links in sections
    case agentWork
    case activity                  // what agents did, newest first (AgentActivityViews.swift)
    case agentActivity(String)     // what one agent did: its profile's id, or an installed agent's user id
    case reviews                   // my pull requests: awaiting review and authored (macOS/ReviewViews.swift)
    case pulse                     // the update feed: project and initiative updates (PulseViews.swift)
    case dashboard(String)         // one dashboard: its insight tiles (DashboardViews.swift)

    /// Destinations that show the issue list.
    var isList: Bool {
        switch self {
        case .myIssues, .team, .triage, .search, .cycle, .project, .view, .newView, .label, .issueList, .user, .release: true
        default: false
        }
    }

    /// The place this is, for the one access check in `AppModel.go` (PlaceAccess.swift).
    var place: (place: PlaceKind, settingsPage: String?) {
        switch self {
        case .inbox: (.inbox, nil)
        case .myIssues: (.myIssues, nil)
        case .drafts: (.drafts, nil)
        case .search: (.search, nil)
        case .team, .triage, .cycles, .archive, .teamHome: (.team, nil)
        case .projects(let team): (team == nil ? .projects : .team, nil)
        case .views(let team), .newView(let team): (team == nil ? .views : .team, nil)
        case .automations(let team): (team == nil ? .automations : .team, nil)
        case .automation: (.automations, nil)
        case .cycle, .project, .view, .label, .issueList, .user, .document, .initiative: (.item, nil)
        case .documents: (.documents, nil)
        case .initiatives: (.initiatives, nil)
        case .dashboard: (.dashboard, nil)
        case .home: (.home, nil)
        case .agentWork: (.agentWork, nil)
        case .activity, .agentActivity: (.activity, nil)
        case .reviews: (.reviews, nil)
        case .pulse: (.pulse, nil)
        case .customers, .customer: (.customers, nil)
        case .releases, .pipeline, .release: (.releases, nil)
        case .settings(let p): (.settings, p.accessName)
        }
    }

    var teamId: String? {
        switch self {
        case .team(let id), .triage(let id), .cycles(let id), .archive(let id): id
        case .projects(let id), .views(let id): id
        case .settings(.team(let id)): id
        case .archive(let id): id
        case .automations(let id): id
        case .teamHome(let id): id
        case .home: nil
        case .inbox, .myIssues, .search, .cycle, .project, .view, .newView, .label, .settings, .drafts, .initiatives, .initiative, .issueList, .user,
             .documents, .document, .automation, .customers, .customer, .releases, .pipeline, .release, .reviews, .agentWork, .activity, .agentActivity, .pulse, .dashboard: nil
        }
    }
}

/// The tabs of a project page.
enum ProjectTab: String, CaseIterable, Hashable {
    /// `requests` shows once the project has a customer request (CustomerViews.swift).
    case overview, requests, updates, issues
    var title: String { rawValue.capitalized }
}

/// Where a tab is: destination, open issue and view tab. Back/forward walk these.
struct Location: Hashable {
    var destination: Destination
    var openIssueId: String?
    var scope: IssueFilter.Scope
    var myTab: MyIssuesTab = .assigned
}

/// The tabs of My issues.
enum MyIssuesTab: String, CaseIterable, Hashable {
    case assigned, created, subscribed, activity
    /// Issues shared with me from teams I'm not in (TEAM-17); listed only when there are some.
    case shared
    var title: String {
        switch self {
        case .assigned: "Assigned"
        case .created: "Created"
        case .subscribed: "Subscribed"
        case .activity: "Activity"
        case .shared: "Shared"
        }
    }
    @MainActor static func visible(_ ws: Workspace) -> [MyIssuesTab] {
        allCases.filter { $0 != .shared || !ws.sharedWithMeIds.isEmpty }
    }
}

/// A window tab with its own history; pinned tabs persist (TangentKit `DesktopTabs`, DesktopTabs.swift).
typealias BrowserTab = DesktopTab<Location>

enum PaletteMode: Equatable {
    case commands
    case status([String])
    case priority([String])
    case assignee([String])
    case labels([String])
    case project([String])
    /// Put issues in a milestone (⇧M).
    case milestone([String])
    case cycle([String])
    case parent([String])
    case estimate([String])
    case dueDate([String])
    /// Quick issue switcher: recent issues, then key and title-word matches (O then I).
    case openIssue
    /// Pick the issue at the other end of a new relation from this one.
    case relate(RelationPick, String)
    /// Remove one of an issue's attachments (pull requests, links, files).
    case attachments(String)
    case newIssueTeam
    /// Put existing issues under this parent, one pick at a time (`HierarchyViews.swift`).
    case attachChildren(String)
    /// Triage: the issue to mark this one a duplicate of and merge into, and a snooze time (`TriageViews.swift`).
    case mergeInto([String])
    case snooze([String])
    /// Move issues to another team (⌘⇧M, `LifecycleViews.swift`).
    case moveTeam([String])
    /// Quick view picker: jump to a saved view by name (O then V, `SavedViewsUI.swift`).
    case openView
    /// The menu narrowed to one kind of thing: typed as "p ", or opened by an O-picker (KeyboardNav.swift).
    case scope(PaletteScope)
    /// Switch to another workspace (server account), or add one (O then W, WorkspaceSwitcher.swift).
    case workspaces
}

/// A relation as seen from the issue that starts it.
enum RelationPick: String, CaseIterable, Equatable {
    case blockedBy, blocking, related, duplicateOf

    var command: String {
        switch self {
        case .blockedBy: "Mark as blocked by…"
        case .blocking: "Mark as blocking…"
        case .related: "Relate to…"
        case .duplicateOf: "Mark as duplicate of…"
        }
    }
    var title: String {
        switch self {
        case .blockedBy: "Blocked by"
        case .blocking: "Blocking"
        case .related: "Related"
        case .duplicateOf: "Duplicate of"
        }
    }
    var glyph: String {
        switch self {
        case .blockedBy: "octagon-x"
        case .blocking: "flag"
        case .related: "git-compare-arrows"
        case .duplicateOf: "copy"
        }
    }

    /// Creates the relation between `issue` and `other`, storing it the way the server expects.
    @MainActor @discardableResult
    func add(_ ws: Workspace, issue: String, other: String) -> String? {
        switch self {
        case .blockedBy: ws.addRelation(.blocks, from: other, to: issue)
        case .blocking: ws.addRelation(.blocks, from: issue, to: other)
        case .related: ws.addRelation(.related, from: issue, to: other)
        case .duplicateOf: ws.addRelation(.duplicate, from: issue, to: other)
        }
    }
}

enum PaletteCommand: Equatable {
    case type(String)
    case move(Int)
    /// Runs the item whose shortcut or title matches (case-insensitive).
    case pick(String)
    /// Presses Enter: runs the highlighted (first) item.
    case enter
}

/// App-wide state shared by the macOS and iOS apps.
@MainActor
@Observable
final class AppModel {
    let workspace: Workspace
    let sync: SyncEngine
    /// This device's composer auto-draft, written as typing pauses (`Composer+Templates.swift`).
    @ObservationIgnored let composerAutosave: ComposerAutosave
    /// A request for the Settings page to act on once it is shown (macOS menu, palette, automation).
    var settingsCommand: SettingsCommand?
    /// Every server account on this device, tokens in the Keychain (TEAM-07, SEC-06,
    /// `WorkspaceSettings.swift` in TangentKit; switching: `AppModel+Accounts` below).
    var accounts: AccountBook
    /// This phone's push registrations: removed on sign-out and account switches, and the
    /// device check answered (TangentKit `PushDevices`, INBOX-18).
    @ObservationIgnored let pushDevices: PushDevices
    /// While adding another workspace: the account to go back to on Cancel.
    var addingAccountFrom: String?
    /// Why a switch did not happen ("3 changes are still sending").
    var accountNotice: String?
    /// The sign-in screen's reason, when an account lost its token ("Sign in again to Lumen…").
    var signInAgainNotice: String?
    /// Settings › Workspace (`WorkspaceSettingsViews.swift`).
    let workspaceSettings = WorkspaceSettingsModel()

    /// Leaving a list drops an insight pick made on it (`InsightsUI.navigated`).
    var destination: Destination = .myIssues {
        didSet {
            if case .projects(let team) = destination, projectUI.pageTeamId != team {
                projectUI.pageTeamId = team
                projectUI.selection = []
                projectUI.pendingPin = nil
                projectUI.filter = ProjectFilter()
                projectUI.period = nil
                projectUI.latestUpdate = nil
                projectUI.showDeleted = false
                openProjectTab(nil)
            }
            if case .document(let id) = destination { workspace.summon(.document(id)) }
            if case .newView(let team) = destination { prepareViewDraft(team: team) }
            InsightsUI.shared.navigated(self)
        }
    }
    var scope: IssueFilter.Scope = .all { didSet { InsightsUI.shared.navigated(self) } }
    var myTab: MyIssuesTab = .assigned
    var projectTab: ProjectTab = .overview {
        didSet { if projectTab != .issues { projectViewId = nil } }
    }
    /// The saved view tab open on a project's page (`ProjectPageViews.swift`); its issues show
    /// under the Issues tab with the view's filters and display.
    var projectViewId: String? { didSet { InsightsUI.shared.navigated(self) } }
    /// The update a link or notification points at, highlighted on the Updates tab.
    var focusedUpdateId: String?
    /// Project list grouping, filters, selection and team tabs (`ProjectPropertyViews.swift`).
    let projectUI = ProjectUIState()
    /// Label settings and label pages (`LabelViews.swift`).
    let labelUI = LabelUIState()
    /// Find in view, peek and hover (`BoardInteraction.swift`).
    let boardUI = BoardUIState()
    /// The notification open in the inbox.
    var inboxSelection: String?
    var selection: [String] = []          // selected issue ids, in list order
    /// Where a shift-click or shift-arrow range starts.
    var selectionAnchor: String?
    /// Filters per view (see `viewKey`), remembered across launches on this device. Display
    /// options are synced per person instead (`view_preferences`, `SavedViews.swift`).
    var viewFilters: [String: ViewFilter] = [:] { didSet { saveViews() } }
    /// The summary sidebar beside a saved view (VIEW-15) and the breakdown it shows.
    var viewSummaryOpen = false
    var viewSummaryKind: Workspace.SummaryKind = .assignee
    /// A line shown over the list after a link could not open what it named.
    var linkNotice: String?
    /// Search page query.
    var searchQuery = ""
    /// Which kind of result the search page lists.
    var searchKind: SearchKind = .issues
    /// Search page order and the last result set (title highlights, snippets, total before the cap).
    var searchSort: SearchSort = .relevance
    @ObservationIgnored private(set) var searchHits: [String: SearchHit] = [:]
    @ObservationIgnored private(set) var searchTotal = 0
    /// How project lists are laid out (list, board or timeline).
    var projectLayout: ProjectLayout = .list
    var filterPanelOpen = false
    /// The advanced filter builder (nested AND/OR groups), FilterBuilder.swift.
    var filterBuilderOpen = false
    /// Text typed into the filter menu (kept here so automation can type into it).
    var filterQuery = ""
    /// The project overview's icon and colour picker.
    var projectIconPickerOpen = false
    /// Automation: keeps a team row's "…" button visible (it normally shows on hover).
    var teamMenuOpen: String?
    /// The comment a notification pointed at: issue detail scrolls to its thread and highlights it.
    var focusedCommentId: String?
    /// Automation: opens the reply box of this thread.
    var replyingTo: String?
    /// The comment being edited in place (one at a time).
    var editingCommentId: String?
    /// Comments threads (CommentsViews.swift): a comment on selected description text waiting to
    /// be posted, resolved threads shown open, and My issues › Activity's issues, newest first.
    var inlineDraft: InlineDraft?
    var expandedResolved: Set<String> = []
    private var activityItems: [SyncEngine.ActivityItem] = []
    var myActivityIds: [String] { activityItems.map(\.issue_id) }
    /// When Activity fetches again (TangentKit `MyActivityRefresh`), and the pending fetch.
    @ObservationIgnored private var myActivityRefresh = MyActivityRefresh()
    @ObservationIgnored private var myActivityTask: Task<Void, Never>?
    var displayPanelOpen = false
    /// True when driven by the automation channel: no focus grabs, no persisted view options.
    static let automated = ProcessInfo.processInfo.environment["TANGENT_AUTOMATION_PORT"] != nil
    /// The keyboard cursor in the list: what Return would open next.
    var focusedIssueId: String? { didSet { if let id = focusedIssueId, id != oldValue { sync.prefetch([.issue(id)]) } } }
    /// The issue shown in the detail view. Its text comes into memory before the view draws.
    var openIssueId: String? { didSet { if let id = openIssueId, id != oldValue { workspace.summon(.issue(id)) } } }
    #if os(macOS)
    var propertyAnchor: CGRect?
    var customDueDate = false
    var palette: PaletteMode? {
        didSet {
            propertyAnchor = nil
            customDueDate = false
        }
    }
    #else
    var palette: PaletteMode?
    #endif
    var newIssue: NewIssueDraft? { didSet { composerChanged(from: oldValue) } }
    var needsConnection = false
    /// A request for the open command menu (type a query, or run an item), consumed by the
    /// menu itself. Lets automated tests drive the menu without synthesising key events.
    var paletteCommand: PaletteCommand?
    /// Section ids whose group is collapsed in the list.
    var collapsedGroups: Set<String> = []
    /// A settings section to scroll to ("workflow", "estimates"); automation sets it.
    var settingsScrollTarget: String?
    /// Settings › Integrations: the directory's catalog, search and category (IntegrationDirectoryView.swift).
    var integrationDirectory = IntegrationDirectoryState()
    let tmetric = TMetricModel()
    var slack = SlackState()  // SlackViews.swift
    var sidebarVisible = true
    #if os(macOS)
    let panes = DesktopPanes()
    #endif

    // Navigation: the active tab's place lives in the fields above; every tab's history and the
    // others' places are in `tabSet` (TangentKit `DesktopTabs`: own history, pinned, reopen).
    var tabSet = DesktopTabs(start: Location(destination: .myIssues, openIssueId: nil, scope: .all))
    var tabs: [BrowserTab] { tabSet.tabs }
    var activeTab: Int { tabSet.activeTab }
    var back: [Location] { tabSet.back }
    var forward: [Location] { tabSet.forward }

    init() {
        let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("Tangent", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let path = ProcessInfo.processInfo.environment["TANGENT_REPLICA"] ?? dir.appendingPathComponent("replica.db").path
        let store = (try? LocalStore(path: path)) ?? (try! LocalStore.inMemory())
        workspace = Workspace(store: store)
        sync = SyncEngine(workspace: workspace, session: SyncEngine.plainSession)
        accounts = Self.makeAccountBook()
        pushDevices = Self.makePushDevices()
        composerAutosave = ComposerAutosave(workspace: workspace)
        flushComposerWhenLeaving()
        boardUI.onHover = { [weak self] in self?.sync.prefetch([.issue($0)]) }
        // People, then installed agents (mentioning an agent starts a session, AgentSessionViews.swift).
        MarkdownEditorController.people = { [weak self] in (self?.workspace.sortedUsers ?? []) + (self?.workspace.mentionableAgents ?? []) }
        MarkdownEditorController.emoji = { [weak self] q in self?.workspace.emojiChoices(matching: q) ?? [] }
        MarkdownEditorController.pages = { [weak self] in self.map { Array($0.workspace.documents.values) } ?? [] }
        // `[[` › New page: made where the editor is (TangentKit `linkedPagePlace`).
        MarkdownEditorController.createPage = { [weak self] title in
            guard let self else { return nil }
            return self.workspace.createLinkedPage(title: title, in: self.linkedPageContext)
        }
        MarkdownStyler.customEmojiURL = { [weak self] name in self?.workspace.customEmoji.values.first { $0.name == name }?.url }
        #if os(macOS)
        MarkdownEditorController.chooseFiles = { FileChooser.choose(for: $0) }
        #endif
        MarkdownEditorController.uploader = { [weak self] data, name, type in
            guard let self else { throw CancellationError() }
            let file = try await self.sync.upload(data, filename: name, contentType: type)
            VideoCaptions.shared.noteUpload(file, data: data, app: self)  // EDIT-26 (VideoCaptions.swift)
            return file
        }
        VideoCaptions.shared.lookup = { [weak self] url in self?.workspace.captions(forFileURL: url, issue: self?.openIssueId) }
        MediaCache.shared.request = { [weak self] url in self?.sync.fileRequest(url) }
        RichEmbedCache.shared.loader = { [weak self] url, refresh in
            guard let self else { throw CancellationError() }
            return try await self.sync.richEmbed(url, refresh: refresh)
        }
        installEditorBlocks()
        #if os(macOS)
        if !Self.automated { RetiredLinearCopies.forget(&accounts) }
        #endif
        if let config = Self.envConfig() {
            accounts.add(config)
        }
        if let config = accounts.activeConfig {
            sync.connect(config)
            loadDoopHosts()
        } else {
            needsConnection = true
            // An account whose token the Keychain lost (SEC-06): sign in again to it.
            if let lost = accounts.active { promptSignInAgain(lost) }
        }
        if let first = workspace.sortedTeams.first { destination = .team(first.id) }
        tabSet = DesktopTabs(start: location)
        loadViews()
        watchRevision()
    }

    /// Every workspace change while My issues › Activity is shown fetches its list again.
    private func watchRevision() {
        withObservationTracking { _ = workspace.revision } onChange: { [weak self] in
            Task { @MainActor in
                guard let self else { return }
                self.noteAccountDetails()  // the switcher's names and the fiscal year (WorkspaceSwitcher.swift)
                self.syncMyActivity()
                self.watchRevision()
            }
        }
    }

    /// Fetches My issues › Activity when the tab comes into view (a click, back or forward,
    /// another tab) or the workspace changed while it is shown.
    func syncMyActivity() {
        let showing = destination == .myIssues && myTab == .activity
        if myActivityRefresh.shouldFetch(showing: showing, revision: workspace.revision) { refreshMyActivity() }
    }

    // MARK: Navigation

    var location: Location { Location(destination: destination, openIssueId: openIssueId, scope: scope, myTab: myTab) }

    func apply(_ l: Location) {
        destination = l.destination
        openIssueId = l.openIssueId
        scope = l.scope
        myTab = l.myTab
        selection = []
        focusedIssueId = l.openIssueId
        syncMyActivity()
        // Back, forward and tabs go through the same access check as `go`.
        recheckPlaceAccess()
    }

    /// Where a refused request lands (`MemberRules.fallback`).
    func fallback(for d: Destination) -> Destination {
        MemberRules.fallback(for: d.place.place).place == .settings ? .settings(.preferences) : .inbox
    }

    /// Checks the page shown again: when my own row arrives after a request was opened as asked,
    /// and when my role changes. A refused page is replaced, not added to history.
    func recheckPlaceAccess() {
        guard MemberRules.access(destination.place.place, settingsPage: destination.place.settingsPage, me: workspace.me) == .redirect else { return }
        destination = fallback(for: destination)
        openIssueId = nil
        selection = []
        focusedIssueId = nil
    }

    /// Records the current place before moving somewhere new. A pinned tab keeps its page: the
    /// move happens in a new tab beside it (MOB-25).
    private func push() {
        if tabSet.activePinned { tabSet.leavePinned(current: location) } else { tabSet.record(location) }
    }

    func goBack() {
        if let l = tabSet.goBack(from: location) { apply(l) }
    }

    func goForward() {
        if let l = tabSet.goForward(from: location) { apply(l) }
    }

    func newTab() {
        tabSet.open(location, current: location)
        // A new tab opens my default home: an agent chat, or the page I chose (AI-14). Without
        // one it keeps the page it was opened from.
        let home = workspace.mySettings.defaultHome
        if AgentHome.opensAgent(defaultHome: home) { AgentChatModel.shared.openHome(self) }
        else if let home, let d = destination(home: home) { go(d) }
    }

    func selectTab(_ index: Int) {
        if let l = tabSet.select(index, current: location) { apply(l) }
    }

    /// Closes a tab; ⌘Z or ⇧⌘T brings it back (MOB-26, DesktopTabs.swift).
    func closeTab(_ index: Int) {
        closeTabs([index])
    }

    /// Short label for a tab, from its location.
    func tabTitle(_ l: Location) -> String {
        if let id = l.openIssueId, let issue = workspace.issues[id] { return issue.title }
        return title(for: l.destination)
    }

    // MARK: Connection

    /// The server and token automation starts with (`TANGENT_SERVER`, `TANGENT_TOKEN`).
    static func envConfig() -> ServerConfig? {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["TANGENT_SERVER"].flatMap(URL.init(string:)), let token = env["TANGENT_TOKEN"] else { return nil }
        return ServerConfig(url: url, token: token)
    }

    /// Tokens in the login Keychain. An automated run keeps its accounts in memory and in its own
    /// defaults, so it never touches the person's Keychain or their list of workspaces.
    static func makeAccountBook() -> AccountBook {
        guard automated else { return AccountBook(defaults: .standard, vault: KeychainVault()) }
        // Evidence for the Keychain path (SEC-06): a Keychain service and defaults of its own
        // that survive relaunches, never the person's list of workspaces or their tokens.
        let env = ProcessInfo.processInfo.environment
        if let service = env["TANGENT_KEYCHAIN_SERVICE"], service.hasPrefix("org.tangent.evidence") {
            let suite = "org.tangent.Tangent.automation.keychain"
            if env["TANGENT_ACCOUNTS_RESET"] == "1" { UserDefaults().removePersistentDomain(forName: suite) }
            return AccountBook(defaults: UserDefaults(suiteName: suite) ?? .standard, vault: KeychainVault(service: service))
        }
        let suite = "org.tangent.Tangent.automation"
        UserDefaults().removePersistentDomain(forName: suite)
        return AccountBook(defaults: UserDefaults(suiteName: suite) ?? .standard, vault: MemoryVault())
    }

    static func makePushDevices() -> PushDevices {
        guard automated else { return PushDevices(defaults: .standard, vault: KeychainVault(service: "org.tangent.push-removals")) }
        let suite = "org.tangent.Tangent.automation.push"
        UserDefaults().removePersistentDomain(forName: suite)
        return PushDevices(defaults: UserDefaults(suiteName: suite) ?? .standard, vault: MemoryVault())
    }

    /// Leaving the open account on this device (sign-out, switch, adding another): this phone
    /// stops getting its alerts. Remembered first, so an offline removal is retried on the next
    /// launch (`PushDevices`).
    func releasePushRegistration() {
        guard let config = sync.config else { return }
        pushDevices.noteSigningOut(of: config)
        Task { await pushDevices.retryRemovals() }
    }

    func connect(url: URL, token: String) {
        let config = ServerConfig(url: url, token: token)
        resetAccountState()
        accounts.add(config)
        // The Keychain refused the token: it works now but won't survive a relaunch (SEC-06).
        accountNotice = accounts.lastError?.errorDescription
        addingAccountFrom = nil
        sync.connect(config)
        loadDoopHosts()
        needsConnection = false
        // A session started in the browser (Google, passkey, emailed link) now names this device (SEC-08).
        Task.detached { try? await SecurityAPI.claimSession(config) }
    }

    /// The sign-in screen for an account whose token is gone, its server filled in.
    func promptSignInAgain(_ account: ServerAccount) {
        connectForm.reset()
        connectForm.server = account.url.absoluteString
        signInAgainNotice = "Sign in again to \(account.title). Its sign-in is no longer on this device."
        needsConnection = true
    }

    /// The window's place and history as one value (TangentKit `AccountNavigation`).
    var navigation: AccountNavigation<Location> {
        get {
            var all = tabs.map(\.location)
            if all.indices.contains(activeTab) { all[activeTab] = location }
            return AccountNavigation(place: location, openIssueId: openIssueId, tabs: all, activeTab: activeTab, back: back, forward: forward,
                                     selection: selection, focusedIssueId: focusedIssueId, collapsedGroups: collapsedGroups, landing: AccountUI.shared.landing)
        }
        set {
            destination = newValue.place.destination
            scope = newValue.place.scope
            myTab = newValue.place.myTab
            openIssueId = newValue.openIssueId
            tabSet = DesktopTabs(tabs: newValue.tabs.map { BrowserTab(location: $0) }, activeTab: newValue.activeTab)
            tabSet.setHistory(back: newValue.back, forward: newValue.forward)
            selection = newValue.selection
            focusedIssueId = newValue.focusedIssueId
            collapsedGroups = newValue.collapsedGroups
            AccountUI.shared.landing = newValue.landing
        }
    }

    /// Per-account screens and places that must not show the previous account's data: adding,
    /// switching or signing in again starts on My issues in one tab, then opens that account's
    /// default home (`landOnMyHome`).
    func resetAccountState() {
        memberAdmin.reset(); auditLog.reset(); inviteForm.reset(); apiAccess.reset(); workspaceSettings.reset(); imports.reset()
        AutomationsUI.shared.reset(); AutomationAuthoringUI.shared.reset(); IdentityUI.shared.reset()
        accountNotice = nil; signInAgainNotice = nil
        navigation = .fresh(start: Location(destination: .myIssues, openIssueId: nil, scope: .all, myTab: .assigned))
        projectTab = .overview
        projectViewId = nil; focusedUpdateId = nil; inboxSelection = nil; selectionAnchor = nil
        focusedCommentId = nil; replyingTo = nil; editingCommentId = nil; inlineDraft = nil; expandedResolved = []; myActivityTask?.cancel(); activityItems = []
        palette = nil; paletteCommand = nil; teamMenuOpen = nil; linkNotice = nil; settingsScrollTarget = nil
        searchQuery = ""; filterQuery = ""; filterPanelOpen = false; filterBuilderOpen = false; displayPanelOpen = false; viewSummaryOpen = false
        projectIconPickerOpen = false; teamPrivacyConfirm = nil
        boardUI.find = nil; boardUI.peekIssueId = nil; boardUI.peekProjectId = nil
        projectUI.viewTab = nil
        projectUI.filter = ProjectFilter()
        projectUI.pendingPin = nil
        ViewEditorUI.shared.reset()
        projectUI.selection = []; labelUI.selection = []; labelUI.editing = nil; labelUI.teamTab = [:]; labelUI.usage = [:]
        slack = SlackState(); integrationDirectory = IntegrationDirectoryState(); tmetric.reset()
        AccountUI.shared.reset()
        AgentChatModel.shared.resetForAccount()  // the previous person's agent chat (AI-02)
    }

    /// The connect screen's fields and progress (kept here so automation can drive it).
    let connectForm = ConnectForm()
    /// Settings › Members' invite form.
    let inviteForm = InviteForm()
    /// Settings › Members' administration list and workspace permissions (`MemberAdmin.swift`).
    let memberAdmin = MemberAdminModel()
    /// Settings › Audit log (`AuditLog.swift`).
    let auditLog = AuditLogModel()
    /// Settings › API (`APISettings.swift`).
    let apiAccess = APIAccessModel()
    /// Settings › Import (`ImportViews.swift`).
    let imports = ImportsModel()
    /// Team settings › Access: the team whose "make private" confirmation is open (`TeamAccess.swift`).
    var teamPrivacyConfirm: String?

    /// A connect link waiting for the person to confirm (`tangent://connect?server=…&token=…`).
    var pendingConnection: ServerConfig?

    /// Opens a `tangent://` link. Connect links (from an invite or sign-in email, or a setup
    /// page) never switch servers silently: they wait in `pendingConnection` for a confirmation.
    func handle(_ url: URL) {
        // `tangent://<server>/<page>`: a page address with tangent:// in front (MOB-03, DesktopTabs.swift).
        if openPageLink(url) { return }
        // `tangent://new?…` and the server's `/new` addresses: a filled-in composer (Composer+Templates.swift).
        if openNewIssueLink(url) { return }
        // `tangent://settings/admins`: the workspace's admins (MEM-06), for anyone signed in.
        if url.scheme == "tangent", url.host == "settings", !needsConnection {
            switch url.path {
            case "/admins": memberAdmin.showAdmins(); go(.settings(.members))
            case "/members": go(.settings(.members))
            case "/audit-log": go(.settings(.auditLog))
            case "/import": go(.settings(.imports))
            case "/api": go(.settings(.api))
            default: break
            }
            return
        }
        // `tangent://milestone/<id>` (a milestone's "Copy link") and `tangent://project/<id>`.
        if url.scheme == "tangent", let id = url.pathComponents.dropFirst().first {
            // `tangent://issue/<KEY-12>`: an issue by identifier, old identifiers of moved issues included.
            if url.host == "issue", let issue = workspace.issue(forKey: id) ?? workspace.issues[id] { openInItsList(issue.id); return }
            if url.host == "milestone", let m = workspace.milestones[id] {
                go(.project(m.projectId)); showMilestone(id); return
            }
            if url.host == "project", workspace.projects[id] != nil {
                go(.project(id))
                // `tangent://project/<id>/issues?filter=…`: the Issues tab with those filters.
                if url.pathComponents.dropFirst().dropFirst().first == "issues" { projectTab = .issues; applyLinkFilter(url) } else { projectTab = .overview }
                return
            }
            // `tangent://view/<id>` (a view's "Copy link"), with `?filter=…` when it was changed.
            if url.host == "view" {
                guard workspace.views[id] != nil else { linkNotice = "This view isn't shared with you, or it was deleted."; return }
                go(.view(id)); applyLinkFilter(url); return
            }
            // `tangent://project-update/<id>` and `tangent://initiative-update/<id>` (an update's "Copy link").
            if let ref = workspace.updateRef(link: url) { openUpdate(ref); return }
            // `tangent://document/<id>`: a page (an `@` reference, "Copy link").
            if url.host == "document" {
                guard workspace.documents[id] != nil else { linkNotice = "This page isn't shared with you, or it was deleted."; return }
                // `#<heading>` (DOC-15): the page opens at that section.
                if let anchor = url.fragment, !anchor.isEmpty { DocumentCollabUI.shared.pendingHeading = (id, anchor) }
                go(.document(id)); return
            }
            // `tangent://review/<owner>/<repo>/<n>`: a pull request in Reviews (REV-21).
            if url.host == "review", let (repo, n) = ReviewsAPI.parsePullURL(url) { openReview(repo: repo, number: n); return }
            // `tangent://comment/<id>` (a comment's "Copy link", CommentsViews.swift).
            if url.host == "comment" {
                if workspace.comment(id) != nil { openComment(id); return }
                Task { if await sync.locate(comment: id) != nil { openComment(id) } else { linkNotice = "This comment was deleted, or you can’t see it." } }
                return
            }
        }
        if openListLink(url) { return }
        // `tangent://connect?server=…&token=…`, or `…&signin=google|email` from a launched
        // team's Ready screen (NewTeamWhere.swift, TangentKit `LaunchLink`).
        guard let link = LaunchLink.parse(url) else { return }
        handleConnectLink(link)
    }

    /// A pull request in Reviews by `owner/repo` and number (REV-21, O then R).
    func openReview(repo: String, number: Int) {
        #if os(macOS)
        ReviewsUI.shared.open(self, repo: repo, number: number)
        #else
        go(.reviews)
        #endif
    }

    func confirmPendingConnection() {
        guard let c = pendingConnection else { return }
        pendingConnection = nil
        if !needsConnection { sync.disconnect() }
        connect(url: c.url, token: c.token)
    }

    /// Log out of the open workspace. Other accounts on this device stay signed in; the most
    /// recently used one opens (SEC-06), else the sign-in screen.
    func signOut() {
        // Logging out ends every session of this account everywhere (SEC-07, AccountSecurity.swift).
        if let config = sync.config { Task.detached { _ = try? await SecurityAPI.signOutEverywhere(config) } }
        SecurityUI.shared.reset()
        releasePushRegistration()
        if let url = sync.config?.url { connectForm.server = url.absoluteString }
        connectForm.reset()
        sync.disconnect()
        resetAccountState()
        AccountUI.shared.reset()  // the next sign-in opens the default home again (PREF-01)
        let next = accounts.activeId.flatMap { accounts.remove($0) }
        if let next {
            destination = .myIssues
            sync.connect(next)
            loadDoopHosts()
        } else {
            needsConnection = true
        }
    }

    /// The workspace's Doop servers (`DoopLinks`, server/src/doop.rs), so the editor draws
    /// their canvas and frame links as previews. Editors restyle when the list changes.
    func loadDoopHosts() {
        guard let c = sync.config else { return }
        Task {
            guard let state = try? await DoopState.fetch(c) else { return }
            DoopUI.shared.state = state
            applyDoopHosts(state.hosts)
        }
    }

    func applyDoopHosts(_ hosts: [String]) {
        guard DoopLinks.hosts != hosts else { return }
        DoopLinks.hosts = hosts
        NotificationCenter.default.post(name: RichEmbedCache.didLoad, object: nil)
    }

    // MARK: Lists

    var filter: IssueFilter {
        switch destination {
        case .myIssues:
            switch myTab {
            // My issues keep triage issues; views leave them out (TRI-16).
            case .assigned: { var f = IssueFilter(assigneeId: workspace.meId ?? "-", scope: .all); f.includesTriage = true; return f }()
            case .created: { var f = IssueFilter(); f.includesTriage = true; return f }()
            case .subscribed: { var f = IssueFilter(); f.subscriberId = workspace.meId ?? "-"; f.includesTriage = true; return f }()
            case .activity: { var f = IssueFilter(); f.issueIds = Set(myActivityIds); f.includesTriage = true; return f }()
            case .shared: { var f = IssueFilter(); f.issueIds = Set(workspace.sharedWithMeIds); f.includesTriage = true; return f }()
            }
        case .team(let id): IssueFilter(teamId: id, scope: scope)
        case .triage(let id): IssueFilter(teamId: id, scope: .triage)
        case .cycle(let id): {
            let cycle = workspace.cycles[id]
            var f = IssueFilter(teamId: cycle?.teamId ?? "-")
            f.includesArchived = cycle?.archivedAt != nil
            f.includesTriage = f.includesArchived
            return f
        }()
        case .project: IssueFilter()
        // A view of projects lists no issues.
        case _ where showsProjectView: IssueFilter(teamId: "-")
        case .view(let id): IssueFilter(teamId: workspace.views[id]?.teamId)
        case .newView: IssueFilter(teamId: ViewEditorUI.shared.draft.scopeTeamId)
        case .label: IssueFilter()
        case .issueList(let ids): { var f = IssueFilter(); f.onlyIssueIds = ids.split(separator: ",").map(String.init); f.includesTriage = true; return f }()
        // An agent's page lists what is delegated to it (people stay assignees, AI-42).
        case .user(let id) where workspace.users[id]?.isAgent == true: { var f = IssueFilter(scope: .all); f.delegateId = id; f.includesTriage = true; return f }()
        case .user(let id): { var f = IssueFilter(assigneeId: id, scope: .all); f.includesTriage = true; return f }()
        // Search spans every team, so its filter menu offers every team's statuses, projects and cycles.
        case .search: IssueFilter()
        case .release(let id): { var f = IssueFilter(); f.issueIds = Set(workspace.issues(inRelease: id).map(\.id)); f.includesTriage = true; return f }()
        default: IssueFilter(teamId: "-", scope: scope)
        }
    }

    var title: String { title(for: destination) }

    func title(for d: Destination) -> String {
        switch d {
        case .inbox: "Inbox"
        case .myIssues: "My issues"
        case .team: "Issues"
        case .triage: "Triage"
        case .cycles: "Cycles"
        case .projects: "Projects"
        case .views: "Views"
        case .search: "Search"
        case .cycle(let id): workspace.cycles[id]?.displayName ?? "Cycle"
        case .project(let id): workspace.projects[id]?.name ?? "Project"
        case .view(let id): workspace.views[id]?.name ?? "View"
        case .newView: "New view"
        case .label(let id): workspace.labels[id].map(workspace.labelPath) ?? "Label"
        case .settings(.labels): "Labels"
        case .settings(.teams): "Teams"
        case .settings(.team(let id)): workspace.teams[id]?.name ?? "Team"
        case .settings(.members): "Members"
        case .settings(.integrations): "Connectors"
        case .settings(.services): "Other services"
        case .settings(.advanced): "Advanced"
        case .settings(.preferences): "Preferences"
        case .settings(.account): "Profile"
        case .settings(.security): "Security"
        case .settings(.workspaceSecurity): "Allowed addresses"
        case .settings(.identity): "Sign-in and domains"
        case .settings(.auditLog): "Audit log"
        case .settings(.api): "API keys"
        case .settings(.templates): "Templates"
        case .settings(.emoji): "Emoji"
        case .settings(.agent), .settings(.agentPersonal): "Tangent Agent"
        case .settings(.ai): "Models and limits"
        case .settings(.usage): "Usage"
        case .settings(.imports): "Data"
        case .settings(.workspace): "General"
        case .settings(.notifications): "Notifications"
        case .drafts: "Drafts"
        case .initiatives: "Initiatives"
        case .initiative(let id): workspace.initiatives[id]?.name ?? "Initiative"
        case .customers: "Customers"
        case .customer(let id): workspace.customers[id]?.name ?? "Customer"
        case .archive: "Archive"
        // A tile's drill-down (DashboardViews.swift) names what it shows.
        case .issueList(let ids): DashboardsUI.shared.drillTitles[ids] ?? (ids.isEmpty ? "Issues" : "\(ids.split(separator: ",").count) linked issues")
        case .user(let id): workspace.users[id]?.name ?? "Person"
        case .documents: "Documents"
        case .document(let id): workspace.documents[id]?.title ?? "Page"
        case .automations: "Automations"
        case .automation(let id): workspace.automation(id)?.name ?? "Automation"
        case .teamHome(let id): workspace.teams[id]?.name ?? "Team"
        case .home: "Home"
        case .settings(.automations): "Automations"
        case .settings(.agents): "Agents"
        case .settings(.projects): "Projects"
        case .settings(.releases): "Releases"
        case .settings(.asks): "Asks"
        case .settings(.codeReviews): "Commit signing"
        case .settings(.mcpConnectors): "MCP connectors"
        case .releases: "Releases"
        case .pipeline(let id): workspace.releasePipelines[id]?.name ?? "Pipeline"
        case .release(let id): workspace.releases[id]?.name ?? "Release"
        case .agentWork: "Agent work"
        case .activity: "Agent activity"
        case .agentActivity(let id): workspace.agent(id)?.name ?? "Agent activity"
        case .reviews: "Reviews"
        case .pulse: "Updates"
        case .settings(.pulse): "Update feed"
        case .dashboard(let id): workspace.dashboards[id]?.name ?? "Dashboard"
        }
    }

    // MARK: View options

    /// Where an editor is, for `[[` › New page: the open issue, else the page on screen.
    var linkedPageContext: LinkedPageContext {
        if let id = openIssueId { return .issue(id) }
        switch destination {
        case .document(let id): return .document(id)
        case .project(let id): return .project(id)
        case .initiative(let id): return .initiative(id)
        case .teamHome(let id): return .team(id)
        case .home: return .workspace
        default: return destination.teamId.map(LinkedPageContext.team) ?? .elsewhere
        }
    }

    /// Identifies a view for its remembered display options and filters.
    var viewKey: String {
        switch destination {
        case .myIssues: "mine/\(myTab.rawValue)"
        case .team(let id): "team/\(id)"
        case .triage(let id): "triage/\(id)"
        case .search: "search"
        case .cycle(let id): "cycle/\(id)"
        case .project(let id): projectViewId.map { "project/\(id)/view/\($0)" } ?? "project/\(id)"
        case .view(let id): "view/\(id)"
        case .newView: "view/new"
        case .label(let id): "label/\(id)"
        case .issueList: "list"
        case .user(let id): "user/\(id)"
        case .release(let id): "release/\(id)"
        default: "other"
        }
    }

    /// Defaults per kind of view: My issues sorts by priority; search shows one ungrouped list.
    func defaultDisplay(_ key: String) -> DisplayOptions {
        // Assigned issues default to the curated buckets; Created and Subscribed by status.
        if key == "mine/assigned" { return DisplayOptions(grouping: .focus, ordering: .priority) }
        if key == "mine/activity" { return DisplayOptions(grouping: .none, ordering: .updated) }
        if key.hasPrefix("mine/") || key.hasPrefix("user/") { return DisplayOptions(grouping: .status, ordering: .priority) }
        if key == "search" { return DisplayOptions(grouping: .none, ordering: .updated) }
        if key == "list" { return DisplayOptions(grouping: .none, ordering: .manual) }
        return DisplayOptions()
    }

    /// Mine for this view, else the workspace default (a saved view's own display, or the
    /// page's shared default), else the built-in default (VIEW-42, VIEW-43).
    var display: DisplayOptions {
        get {
            if case .newView = destination { return ViewEditorUI.shared.draft.issueDisplay }
            return workspace.display(for: viewKey, builtIn: defaultDisplay(viewKey))
        }
        // Matching what everyone starts with again drops my own copy.
        set {
            if case .newView = destination { ViewEditorUI.shared.draft.issueDisplay = newValue; return }
            guard !showsProjectView else { return }  // its options are the project list's
            workspace.setPersonalDisplay(viewKey, newValue == (workspace.workspaceDisplay(viewKey) ?? defaultDisplay(viewKey)) ? nil : newValue)
        }
    }

    /// Whether my display options for this view differ from what everyone starts with.
    var displayIsPersonal: Bool {
        guard let mine = workspace.personalDisplay(viewKey) else { return false }
        return mine != (workspace.workspaceDisplay(viewKey) ?? defaultDisplay(viewKey))
    }

    /// Back to the workspace default for this view.
    func resetDisplay() { workspace.setPersonalDisplay(viewKey, nil) }

    /// Makes my display options everyone's default for this view.
    func saveDisplayAsDefault() { workspace.saveDisplayAsDefault(viewKey, display) }

    var viewFilter: ViewFilter {
        get {
            if case .newView = destination { return ViewEditorUI.shared.draft.issueFilter }
            return viewFilters[viewKey] ?? savedFilter ?? ViewFilter()
        }
        // An empty group just added in the builder must survive, so only a bare filter counts as none.
        set {
            if case .newView = destination { ViewEditorUI.shared.draft.issueFilter = newValue; return }
            guard !showsProjectView else { return }
            viewFilters[viewKey] = newValue.conditions.isEmpty && newValue.groups.isEmpty && savedFilter == nil ? nil : newValue
        }
    }

    /// The project's issues, filtered to one milestone (milestone rows on the overview).
    func showMilestone(_ id: String) {
        var f = viewFilter
        f.remove(.milestone)
        f.conditions.append(FilterCondition(.milestone, .in, [id]))
        viewFilter = f
        projectTab = .issues
    }

    // MARK: Saved views

    private var openView: SavedView? {
        if case .view(let id) = destination { return workspace.views[id].flatMap { $0.kind == .issues ? $0 : nil } }
        // A project's view tab.
        if case .project(let pid) = destination, let vid = projectViewId, let v = workspace.views[vid], v.projectId == pid { return v }
        return nil
    }

    /// The open saved view's own filters and display options (nil elsewhere).
    var savedFilter: ViewFilter? { openView.flatMap { ViewJSON.decode(ViewFilter.self, $0.filtersJSON) } }
    var savedDisplay: DisplayOptions? { openView.flatMap { _ in workspace.workspaceDisplay(viewKey) } }

    /// True when the open saved view has unsaved filter or display changes.
    var viewHasChanges: Bool {
        guard openView != nil else { return false }
        return (viewFilters[viewKey].map { $0 != savedFilter } ?? false) || (workspace.personalDisplay(viewKey).map { $0 != savedDisplay } ?? false)
    }

    /// Writes the open view's current filters and display back to it.
    func saveViewChanges() {
        guard let v = openView else { return }
        workspace.updateView(v.id, filters: ViewJSON.encode(viewFilter), display: ViewJSON.encode(display))
        viewFilters[viewKey] = nil
        resetDisplay()
    }

    func discardViewChanges() {
        viewFilters[viewKey] = nil
        resetDisplay()
    }

    /// Saves the current list's filters and display as a new view, and opens it.
    @discardableResult
    func saveAsView(name: String, shared: Bool = true) -> String? {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !n.isEmpty else { return nil }
        // Inside a project: a new tab of that project (its scope is implied by the page).
        if case .project(let pid) = destination {
            let (f, d) = (viewFilter, display)
            viewFilters[viewKey] = nil
            resetDisplay()
            let id = workspace.createProjectTab(projectId: pid, name: n, filters: ViewJSON.encode(f), display: ViewJSON.encode(d))
            projectTab = .issues
            projectViewId = id
            return id
        }
        let team = filter.teamId.flatMap { workspace.teams[$0] != nil ? $0 : nil }
        let id = workspace.createView(name: n, teamId: team, filters: ViewJSON.encode(effectiveViewFilter),
                                      display: ViewJSON.encode(display), shared: shared)
        go(.view(id))
        return id
    }

    private static let viewsKey = "tangent.views.v1"
    /// Automated runs always start from defaults and never write them back.
    private var persistsViews: Bool { !Self.automated }

    private func loadViews() {
        guard persistsViews, let data = UserDefaults.standard.data(forKey: Self.viewsKey),
              let saved = try? JSONDecoder().decode(SavedViews.self, from: data) else { return }
        viewFilters = saved.filters
    }

    private func saveViews() {
        guard persistsViews else { return }
        UserDefaults.standard.set(try? JSONEncoder().encode(SavedViews(filters: viewFilters)), forKey: Self.viewsKey)
    }

    private struct SavedViews: Codable { var filters: [String: ViewFilter] }

    // MARK: Sections

    #if os(macOS)
    // The actor's last interaction may be much older than the issue's latest update.
    private func activityDays(_ issues: [Issue]) -> [IssueSection] {
        let calendar = Calendar.current
        let today = calendar.startOfDay(for: Date())
        let dates = Dictionary(activityItems.map { ($0.issue_id, Dates.parse($0.at)) }, uniquingKeysWith: { a, _ in a }).compactMapValues { $0 }
        let days = Dictionary(grouping: issues) { issue in
            calendar.startOfDay(for: dates[issue.id] ?? issue.updatedAt)
        }
        return days.keys.sorted(by: >).map { day in
            let age = calendar.dateComponents([.day], from: day, to: today).day ?? 0
            let label = age == 0 ? "Today" : age == 1 ? "Yesterday" :
                age > 1 && age < 7 ? "\(age) days ago" : day.formatted(date: .abbreviated, time: .omitted)
            return IssueSection(id: "activity/\(Int(day.timeIntervalSince1970))", title: label,
                                value: .all, issues: days[day] ?? [])
        }
    }
    #endif

    /// Sections for the current view, cached until the data or the view's options change,
    /// so J/K and re-renders don't regroup every issue.
    var sections: [IssueSection] {
        let isSearch: Bool = { if case .search = destination { return true }; return false }()
        let activityKey = destination == .myIssues && myTab == .activity
            ? activityItems.map { $0.issue_id + "@" + ($0.at ?? "") }.joined(separator: ",") : ""
        let key = SectionsKey(revision: workspace.revision, filter: filter, view: effectiveViewFilter, display: display, query: searchQuery + "\u{1}" + searchSort.rawValue + "\u{0}" + (boardUI.activeFind ?? "") + "\u{2}" + activityKey + "\u{3}\(InsightsUI.shared.activePick(self)?.hashValue ?? 0)", search: isSearch)
        if let cached = sectionsCache, cached.key == key { return cached.sections }
        var result: [IssueSection]
        if case .search = destination {
            // Search: one list in the chosen order, narrowed by the view's filters (@ tokens and the filter menu).
            let found = workspace.searchIssues(SearchText.withoutMention(searchQuery), filter: effectiveViewFilter, sort: searchSort)
            searchHits = Dictionary(found.hits.map { ($0.issue.id, $0) }, uniquingKeysWith: { a, _ in a })
            searchTotal = found.total
            result = found.hits.isEmpty ? [] : [IssueSection(id: "search", title: "Issues", value: .all, issues: found.hits.map(\.issue))]
        } else {
            result = workspace.sections(filter, view: effectiveViewFilter, display: display)
            // My issues › Activity lists most recent activity first when it is not grouped.
            if destination == .myIssues, myTab == .activity, display.grouping == .none {
                let rank = Dictionary(myActivityIds.enumerated().map { ($1, $0) }, uniquingKeysWith: { a, _ in a })
                result = result.map { var s = $0; s.issues.sort { rank[$0.id, default: .max] < rank[$1.id, default: .max] }; return s }
                #if os(macOS)
                if display.layout == .list, display.subGrouping == .none {
                    result = activityDays(result.flatMap(\.issues))
                }
                #endif
            }
        }
        result = applyFind(result)
        // A bar, row or cell clicked in the Insights panel narrows the list until cleared (INS-06, INS-09).
        result = InsightPick.narrow(result, to: InsightsUI.shared.activePick(self))
        sectionsCache = (key, result)
        return result
    }

    /// The view's filter plus conditions the page itself implies (My issues › Created).
    var effectiveViewFilter: ViewFilter {
        // `requiring` keeps the page's own scope mandatory even when the view matches `any`.
        switch destination {
        case .myIssues where myTab == .created: return viewFilter.requiring([FilterCondition(.creator, .in, [workspace.meId ?? "-"])])
        case .cycle(let id): return viewFilter.requiring([FilterCondition(.cycle, .in, [id])])
        case .project(let id):
            var scope = [FilterCondition(.project, .in, [id])]
            // A multi-team project's team tab.
            if let t = projectUI.teamTab[id], workspace.projects[id]?.teamIds.contains(t) == true { scope.append(FilterCondition(.team, .in, [t])) }
            return viewFilter.requiring(scope)
        case .label(let id): return viewFilter.requiring(labelUI.scope(id, in: workspace))
        default: return viewFilter
        }
    }

    /// Identifies the current `sections` value plus collapse state; changes exactly when the list must rebuild.
    var sectionsVersion: Int {
        var h = Hasher()
        h.combine(workspace.revision); h.combine(filter); h.combine(effectiveViewFilter); h.combine(display); h.combine(collapsedGroups); h.combine(searchQuery); h.combine(searchSort); h.combine(boardUI.activeFind); h.combine(activityItems)
        h.combine(InsightsUI.shared.activePick(self))
        return h.finalize()
    }

    /// Issue ids in list order, skipping collapsed groups (what J/K walks).
    var visibleIssueIds: [String] {
        if display.layout == .board { return boardIssueIds }
        var seen = Set<String>()
        return sections.filter { display.layout == .board || !collapsedGroups.contains($0.id) }
            .flatMap { $0.issues.map(\.id) }.filter { seen.insert($0).inserted }
    }

    func toggleGroup(_ sectionId: String) {
        if collapsedGroups.contains(sectionId) { collapsedGroups.remove(sectionId) } else { collapsedGroups.insert(sectionId) }
    }

    @ObservationIgnored private var sectionsCache: (key: SectionsKey, sections: [IssueSection])?
    private struct SectionsKey: Equatable { var revision: Int; var filter: IssueFilter; var view: ViewFilter; var display: DisplayOptions; var query: String; var search: Bool }

    /// Every issue match on the search page (not only the hits shown), for the Issues tab
    /// title. Reads the search `sections` already ran instead of searching again.
    var searchIssueTotal: Int {
        _ = sections
        return searchTotal
    }

    // MARK: Selection

    /// Click with modifiers: Cmd toggles one row, Shift extends from the anchor.
    func select(_ id: String, extend: Bool, toggle: Bool) {
        let ids = visibleIssueIds
        if extend, let anchor = selectionAnchor ?? focusedIssueId, let a = ids.firstIndex(of: anchor), let b = ids.firstIndex(of: id) {
            let range = ids[min(a, b)...max(a, b)]
            var next = selection.filter { !range.contains($0) }
            next.append(contentsOf: range)
            selection = ids.filter { next.contains($0) }
        } else if toggle || extend {
            if let i = selection.firstIndex(of: id) { selection.remove(at: i) } else { selection.append(id) }
            selectionAnchor = id
        } else {
            selection = [id]
            selectionAnchor = id
        }
        focusedIssueId = id
    }

    /// Shift-up / shift-down: extend the selection by one row from the focus.
    func extendSelection(_ delta: Int) {
        let ids = visibleIssueIds
        guard !ids.isEmpty else { return }
        guard let f = focusedIssueId, let i = ids.firstIndex(of: f) else { focusedIssueId = ids.first; select(ids[0], extend: false, toggle: true); return }
        if selection.isEmpty { selection = [f]; selectionAnchor = f }
        let next = ids[min(max(i + delta, 0), ids.count - 1)]
        select(next, extend: true, toggle: false)
    }

    func selectAll() {
        selection = visibleIssueIds
        selectionAnchor = selection.first
    }

    func clearSelection() {
        selection = []
        selectionAnchor = nil
    }

    // MARK: Clipboard

    /// The focused or open issue's git branch name, on the clipboard; then the issue moves to
    /// started when I asked for that (GIT-30), unless ⌥ is held (`skipStart`).
    @discardableResult
    func copyBranchName(skipStart: Bool? = nil) -> String? {
        guard let id = targetIssueIds.first else { return nil }
        let name = workspace.copyBranchName(id, to: pasteboard, skipStart: skipStart ?? Self.skipStartHeld)
        if let name { lastCopied = name }
        return name
    }

    @discardableResult
    func copyIdentifier() -> String? {
        guard let id = targetIssueIds.first, let issue = workspace.issues[id] else { return nil }
        let ident = workspace.identifier(issue)
        copy(ident)
        return ident
    }

    /// Last text copied, so automation can check it without reading the system clipboard.
    private(set) var lastCopied: String?

    /// Where copied text goes (AppModel+DevPrefs.swift): the system pasteboard, except in
    /// automated runs, which only record it, so they never touch the user's clipboard.
    @ObservationIgnored var pasteboard: TextPasteboard = AppModel.automated ? RecordingPasteboard() : SystemPasteboard()

    func copy(_ text: String) {
        lastCopied = text
        pasteboard.setString(text)
    }

    // MARK: Creating from a section

    /// "+" on a group: a new issue that starts with the group's value (and a swimlane's).
    func startNewIssue(in section: IssueSection, lane: SectionValue? = nil) {
        let teamId: String? = {
            if case .team(let t) = section.value { return t }
            return filter.teamId ?? destination.teamId
        }()
        startNewIssue(teamId: teamId, resume: false)
        guard var d = newIssue else { return }
        for value in [section.value] + (lane.map { [$0] } ?? []) {
        switch value {
        case .state(let type, let name):
            let team = workspace.teamStates(d.teamId)
            d.stateId = (team.first { $0.type == type && $0.name == name } ?? team.first { $0.type == type })?.id ?? d.stateId
        case .priority(let p): d.priority = p
        case .assignee(let id): d.assigneeId = id
        case .label(let id): if let id, let own = workspace.equivalentLabel(id, team: d.teamId) { d.labelIds = [own] }
        case .parent(let id): d.parentId = id
        case .project(let id): if let id, workspace.projects[id]?.isLive == true { d.projectId = id }
        case .cycle(let id): if let id, workspace.cycles[id]?.teamId == d.teamId, workspace.cycles[id]?.archivedAt == nil { d.cycleId = id }
        case .milestone(let id):
            if let id, let m = workspace.milestones[id], workspace.projects[m.projectId]?.isLive == true { d.projectId = m.projectId; d.milestoneId = id }
        case .focus(let b): if b == .urgent { d.priority = .urgent }
        case .team, .all, .sla, .release: break
        case .customer: break  // the request is added afterwards, from the issue (CustomerViews.swift)
        }
        }
        newIssue = d
    }

    /// Issues that keyboard actions apply to: the selection, else the focused or open issue.
    var targetIssueIds: [String] {
        if let open = openIssueId { return [open] }
        if !selection.isEmpty { return selection }
        return focusedIssueId.map { [$0] } ?? []
    }

    var editableIssueIds: [String] {
        targetIssueIds.filter { workspace.issues[$0]?.archivedAt == nil }
    }

    /// The page shows an issue list (a project only on its Issues tab).
    var pageListsIssues: Bool {
        if case .project = destination { return projectTab == .issues }
        return destination.isList
    }

    /// The issue ⌘P prints (PrintTarget): the open one, or the one selected or focused in the
    /// list this page shows; never a stale focus from another page.
    var printIssueId: String? { pageIssueIds.count == 1 ? pageIssueIds[0] : nil }

    /// What ⌥⌘C copies: the open issue, or the selected or focused issues of the list shown.
    var pageIssueIds: [String] {
        // The inbox shows the selected notification's issue beside the list: that one is open.
        var inboxIssue: String?
        if case .inbox = destination, let n = inboxSelection.flatMap({ workspace.notifications[$0] }), let i = n.issueId, workspace.issues[i] != nil { inboxIssue = i }
        return PrintTarget.issues(openIssueId: openIssueId ?? inboxIssue, pageListsIssues: pageListsIssues, selection: selection,
                           focusedIssueId: focusedIssueId, visibleIssueIds: pageListsIssues ? visibleIssueIds : [])
    }

    func go(_ d: Destination) {
        // The one access check for every request (chords, menus, links, pickers): guests asking
        // for a workspace-wide place land on their inbox, or Preferences for a settings page
        // (MEM-13, PlaceAccess.swift). Before my own row loads the page opens as asked and
        // `recheckPlaceAccess` decides once it arrives.
        if MemberRules.access(d.place.place, settingsPage: d.place.settingsPage, me: workspace.me) == .redirect { go(fallback(for: d)); return }
        // A project's, initiative's or initiatives page's own view opens there; every other view
        // has a page of its own.
        if case .view(let id) = d, let v = workspace.views[id] {
            if let pid = v.projectId { go(.project(pid)); projectTab = .issues; projectViewId = id; return }
            if v.kind == .projects, let iid = v.initiativeId { go(.initiative(iid)); InitiativeTreeUI.shared.tab[iid] = id; return }
            if v.kind == .initiatives { go(.initiatives); InitiativeViewUI.shared.open(id, in: workspace); return }
        }
        guard d != destination || openIssueId != nil else { return }
        push()
        linkNotice = nil
        destination = d
        projectViewId = nil
        openIssueId = nil
        selection = []
        focusedIssueId = nil
        focusedCommentId = nil
        boardUI.reset()
        syncMyActivity()
        #if os(macOS)
        if let place = d.recentPlace { workspace.recents.record(place) }  // "Recently viewed" (macOS/RecentlyViewed.swift)
        #endif
    }

    func setMyTab(_ tab: MyIssuesTab) {
        // Clicking Activity again fetches it again.
        guard tab != myTab else { if tab == .activity { refreshMyActivity() }; return }
        push()
        myTab = tab
        selection = []
        focusedIssueId = nil
        syncMyActivity()
    }

    /// My issues › Activity: the issues I most recently acted on (from the server). A burst of
    /// changes makes one request.
    func refreshMyActivity() {
        myActivityTask?.cancel()
        myActivityTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(150))
            guard !Task.isCancelled, let self, let items = try? await self.sync.myActivityItems(), !Task.isCancelled else { return }
            self.activityItems = items
        }
    }

    /// Opens an issue. Moving between issues inside the detail view (J/K) replaces the
    /// current history entry instead of adding one, like the reference app.
    func open(_ issueId: String) {
        if openIssueId == nil { push() }
        // This device's recents (search page, quick switcher); opening from search keeps the query too.
        workspace.recents.recordView(issueId)
        if case .search = destination, !SearchText.withoutMention(searchQuery).trimmingCharacters(in: .whitespaces).isEmpty {
            workspace.recents.recordSearch(SearchText.withoutMention(searchQuery))
        }
        openIssueId = issueId
        focusedIssueId = issueId
        focusedCommentId = nil   // a notification's comment highlight belongs to the inbox
        boardUI.find = nil       // find in view belongs to the list; Esc then closes the issue
    }

    /// Opens an issue over its own team's list (its triage queue while it waits there), so the
    /// sidebar shows where it lives: an issue opened by a link, or from the inbox on its own
    /// page. From a list of its team it opens in place, as a row click does (TangentKit
    /// `IssueLinkLanding`).
    func openInItsList(_ issueId: String) {
        guard let issue = workspace.issues[issueId] else { return }
        let current: IssueLinkLanding.Place = switch destination {
        case .team(let t): .team(t)
        case .triage(let t): .triage(t)
        default: .other
        }
        guard let land = IssueLinkLanding.landing(current: current, issueTeamId: issue.teamId, inTriage: workspace.isInTriage(issue)) else {
            open(issueId); return
        }
        let target: Destination = if case .triage(let t) = land { .triage(t) } else { .team(issue.teamId) }
        go(target)
        // A refused list (a guest's workspace-wide page) opens the issue where `go` landed.
        guard destination == target else { open(issueId); return }
        // `go` recorded where I was; the issue opens on top of the list without a second entry,
        // so Back returns to the page the link was followed from.
        workspace.recents.recordView(issueId)
        openIssueId = issueId
        focusedIssueId = issueId
        focusedCommentId = nil
        boardUI.find = nil
    }

    func closeIssue() {
        guard openIssueId != nil else { return }
        push()
        openIssueId = nil
    }

    /// `resume`: a plain "new issue" first reopens what was left in the composer on this device.
    func startNewIssue(teamId: String? = nil, stateId: String? = nil, resume: Bool = true) {
        if resume, teamId == nil, stateId == nil, resumeStashedComposer() { return }
        let page: String? = {
            if case .team(let id) = destination { return id }
            if case .cycle(let id) = destination, let t = workspace.cycles[id]?.teamId { return t }
            if case .project(let id) = destination, let t = workspace.projects[id]?.teamIds.first { return t }
            if case .label(let id) = destination, let t = labelUI.teamTab[id] ?? workspace.labels[id]?.teamId { return t }
            if let t = filter.teamId, workspace.teams[t] != nil { return t }
            if let open = openIssueId { return workspace.issues[open]?.teamId }
            return nil
        }()
        // Never a retired or deleted team, even from its own page (`Workspace.composerTeam`).
        guard let team = workspace.composerTeam(preferring: [teamId, page]) else { return }
        var draft = NewIssueDraft(teamId: team)
        // Made in the triage view, or by someone outside a team with triage: it starts in triage (TRI-02).
        let inTriage: Bool = { if case .triage(let t) = destination { return t == team }; return false }()
        draft.stateId = stateId.flatMap { workspace.states[$0]?.teamId == team ? $0 : nil } ?? workspace.newIssueStartState(team: team, inTriageView: inTriage)?.id
        // Issues created on a page join what the page shows.
        switch destination {
        case .myIssues: draft.assigneeId = workspace.meId
        case .project(let id) where openIssueId == nil && workspace.projects[id]?.isLive == true:
            draft.projectId = id
            // A project view filtered to one milestone starts new issues in it.
            let picked = viewFilter.conditions.first { $0.field == .milestone && $0.op == .in && $0.values.count == 1 }?.values.first ?? nil
            if let m = picked, workspace.milestones[m]?.projectId == id { draft.milestoneId = m }
        case .cycle(let id) where openIssueId == nil && workspace.cycles[id]?.teamId == team && workspace.cycles[id]?.archivedAt == nil && workspace.cycles[id]?.completedAt == nil: draft.cycleId = id
        case .label(let id) where openIssueId == nil: if let own = workspace.equivalentLabel(id, team: team), workspace.labels[own]?.isGroup == false { draft.labelIds = [own] }
        default: break
        }
        applyDefaultTemplate(&draft)
        draft.assigneeId = SelfAssign.newIssueAssignee(chosen: draft.assigneeId, settings: workspace.mySettings, me: workspace.meId)  // PREF-12
        newIssue = draft
    }

    /// A new issue under `parentId`, starting with what it inherits: team, priority, project,
    /// cycle and (when the parent is mine) assignee, never labels (`Workspace.subIssueDefaults`).
    func startSubIssue(of parentId: String) {
        guard let inherit = workspace.subIssueDefaults(parent: parentId) else { return }
        var d = NewIssueDraft(teamId: inherit.teamId)
        d.stateId = workspace.defaultState(team: inherit.teamId)?.id
        d.parentId = parentId
        d.priority = inherit.priority
        d.projectId = inherit.projectId
        d.cycleId = inherit.cycleId
        d.assigneeId = inherit.assigneeId
        newIssue = d
    }

    func submitNewIssue() {
        guard prepareComposerSubmit(), let d = newIssue, !d.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        createFromDraft()
    }
}

struct NewIssueDraft: Equatable {
    var teamId: String
    var title = ""
    var description = ""
    var stateId: String?
    var priority: Priority = .none
    var assigneeId: String?
    /// An agent picked in the Assignee menu: the new issue is delegated to it.
    var delegateId: String?
    var labelIds: [String] = []
    var parentId: String?
    var projectId: String?
    var cycleId: String?
    var milestoneId: String?
    /// "New related issue": linked as related to this issue once created.
    var relatedTo: String?
    /// Keep the composer open after creating, for the next issue; `reuseValues` keeps its properties.
    var createMore = false
    var reuseValues = true
    /// Issues created so far in this create-more run.
    var created = 0
    /// Template, link and draft state (Composer+Templates.swift).
    var extras = ComposerExtras()
    /// The Repeat chip: the new issue starts a recurring series (`LifecycleViews.swift`).
    var repeats: ComposerRepeat?
    /// Made from selected editor text: that text becomes a mention of the new issue (EditorBlocks+App.swift).
    var fromSelection: SelectionSource?
}

enum SettingsCommand: Equatable { case newTeam }

enum SearchKind: String, CaseIterable, Hashable {
    case issues, projects, views, documents
    var title: String { rawValue.capitalized }
}
