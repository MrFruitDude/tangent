import Foundation
import TangentKit

// The desktop shell's model side: closing, reopening and pinning
// window tabs (MOB-05, MOB-25, MOB-26), pinned tabs kept across restarts, and page links behind
// `tangent://` (MOB-03). The tab logic itself is TangentKit's `DesktopTabs`.

extension AppModel {
    // MARK: Closing and reopening (MOB-26)

    /// Closes these tabs as one batch: ⌘Z (when no edit came after) or ⇧⌘T brings them back.
    func closeTabs(_ indices: [Int]) {
        if let l = tabSet.close(indices, current: location, undoMark: workspace.undoMark) { apply(l) }
    }

    func closeOtherTabs(_ index: Int) {
        if let l = tabSet.closeOthers(index, current: location, undoMark: workspace.undoMark) { apply(l) }
    }

    func closeTabsToRight(_ index: Int) {
        if let l = tabSet.closeToRight(index, current: location, undoMark: workspace.undoMark) { apply(l) }
    }

    /// Brings back the most recently closed tab, or the whole batch closed with it.
    @discardableResult
    func reopenClosedTabs() -> Bool {
        guard let l = tabSet.reopenClosed(current: location) else { return false }
        apply(l)
        return true
    }

    var canReopenTabs: Bool { !tabSet.closed.isEmpty }

    /// ⌘Z outside text fields: reopens closed tabs when that was the last undoable thing, else
    /// takes back the last edit (`undoLastAction`).
    func undoOrReopenTabs() -> Bool {
        if tabSet.undoReopensTabs(lastEdit: workspace.lastUndoableEdit) { return reopenClosedTabs() }
        return undoLastAction()
    }

    // MARK: Pinned tabs (MOB-25)

    func setTabPinned(_ index: Int, _ pinned: Bool) {
        tabSet.setPinned(index, pinned, current: location)
        savePinnedTabs()
    }

    /// Where this account's pinned tabs are kept on this Mac (automated runs use their own suite).
    static let tabDefaults: UserDefaults = {
        guard automated else { return .standard }
        let suite = "org.tangent.Tangent.automation.tabs"
        if ProcessInfo.processInfo.environment["TANGENT_TABS_RESET"] == "1" { UserDefaults().removePersistentDomain(forName: suite) }
        return UserDefaults(suiteName: suite) ?? .standard
    }()

    var pinnedTabsKey: String { PinnedTabStore.key(server: sync.config?.url, userId: workspace.meId) }

    func savePinnedTabs() {
        guard sync.config != nil, workspace.meId != nil else { return }
        var places = tabSet.pinnedLocations
        // The shown tab's live place, when it is pinned.
        if tabSet.activePinned, let i = places.firstIndex(of: tabSet.tabs[tabSet.activeTab].location) { places[i] = location }
        Self.tabDefaults.set(PinnedTabStore.encode(places.compactMap(LocationCodec.encode)), forKey: pinnedTabsKey)
    }

    /// Puts this account's pinned tabs back after a launch or sign-in.
    func restorePinnedTabs() {
        guard sync.config != nil, workspace.meId != nil else { return }
        let saved = PinnedTabStore.decode(Self.tabDefaults.string(forKey: pinnedTabsKey)).compactMap(LocationCodec.decode)
        tabSet.restorePinned(saved)
    }

    // MARK: Page links (MOB-03)

    /// `tangent://<server>/<page>`: a server page address with `tangent://` in front opens that
    /// page here. A link for another server says so instead of opening a lookalike page here.
    func openPageLink(_ url: URL) -> Bool {
        guard let link = PageLink.appLink(url) else { return false }
        if let host = PageLink.host(of: url), let server = sync.config?.url, !PageLink.sameServer(host, server) {
            linkNotice = PageLink.otherServerNotice(host: host, server: server)
            return true
        }
        handle(link)
        return true
    }
}

/// A tab's place as text, for pinned tabs kept on disk: `{"d":"project","a":"<id>","i":…}`.
enum LocationCodec {
    static func encode(_ l: Location) -> String? {
        let (name, arg) = name(l.destination)
        var o: [String: String] = ["d": name, "s": scope(l.scope), "m": l.myTab.rawValue]
        if let arg { o["a"] = arg }
        if let i = l.openIssueId { o["i"] = i }
        guard let data = try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys]) else { return nil }
        return String(decoding: data, as: UTF8.self)
    }

    static func decode(_ s: String) -> Location? {
        guard let o = (try? JSONSerialization.jsonObject(with: Data(s.utf8))) as? [String: String], let name = o["d"],
              let d = destination(name, o["a"]) else { return nil }
        let sc: IssueFilter.Scope = switch o["s"] {
        case "active": .active
        case "backlog": .backlog
        case "triage": .triage
        case "archived": .archived
        default: .all
        }
        return Location(destination: d, openIssueId: o["i"], scope: sc, myTab: o["m"].flatMap(MyIssuesTab.init(rawValue:)) ?? .assigned)
    }

    private static func scope(_ s: IssueFilter.Scope) -> String {
        switch s {
        case .all: "all"
        case .active: "active"
        case .backlog: "backlog"
        case .triage: "triage"
        case .archived: "archived"
        }
    }

    private static func name(_ d: Destination) -> (String, String?) {
        switch d {
        case .inbox: ("inbox", nil)
        case .myIssues: ("myIssues", nil)
        case .team(let id): ("team", id)
        case .triage(let id): ("triage", id)
        case .cycles(let id): ("cycles", id)
        case .projects(let id): ("projects", id)
        case .views(let id): ("views", id)
        case .search: ("search", nil)
        case .cycle(let id): ("cycle", id)
        case .project(let id): ("project", id)
        case .view(let id): ("view", id)
        case .newView(let id): ("newView", id)
        case .label(let id): ("label", id)
        case .settings(let p): ("settings", settings(p))
        case .drafts: ("drafts", nil)
        case .initiatives: ("initiatives", nil)
        case .initiative(let id): ("initiative", id)
        case .archive(let id): ("archive", id)
        case .issueList(let ids): ("issueList", ids)
        case .user(let id): ("user", id)
        case .documents: ("documents", nil)
        case .document(let id): ("document", id)
        case .automations(let id): ("automations", id)
        case .automation(let id): ("automation", id)
        case .customers: ("customers", nil)
        case .customer(let id): ("customer", id)
        case .releases: ("releases", nil)
        case .pipeline(let id): ("pipeline", id)
        case .release(let id): ("release", id)
        case .teamHome(let id): ("teamHome", id)
        case .home: ("home", nil)
        case .agentWork: ("agentWork", nil)
        case .activity: ("activity", nil)
        case .agentActivity(let id): ("agentActivity", id)
        case .reviews: ("reviews", nil)
        case .pulse: ("pulse", nil)
        case .dashboard(let id): ("dashboard", id)
        }
    }

    private static func destination(_ name: String, _ a: String?) -> Destination? {
        switch (name, a) {
        case ("inbox", _): .inbox
        case ("myIssues", _): .myIssues
        case ("team", let id?): .team(id)
        case ("triage", let id?): .triage(id)
        case ("cycles", let id?): .cycles(id)
        case ("projects", let id): .projects(id)
        case ("views", let id): .views(id)
        case ("search", _): .search
        case ("cycle", let id?): .cycle(id)
        case ("project", let id?): .project(id)
        case ("view", let id?): .view(id)
        case ("newView", let id): .newView(id)
        case ("label", let id?): .label(id)
        case ("settings", let p?): settingsPage(p).map(Destination.settings)
        case ("drafts", _): .drafts
        case ("initiatives", _): .initiatives
        case ("initiative", let id?): .initiative(id)
        case ("archive", let id?): .archive(id)
        case ("issueList", let ids?): .issueList(ids)
        case ("user", let id?): .user(id)
        case ("documents", _): .documents
        case ("document", let id?): .document(id)
        case ("automations", let id): .automations(id)
        case ("automation", let id?): .automation(id)
        case ("customers", _): .customers
        case ("customer", let id?): .customer(id)
        case ("releases", _): .releases
        case ("pipeline", let id?): .pipeline(id)
        case ("release", let id?): .release(id)
        case ("teamHome", let id?): .teamHome(id)
        case ("home", _): .home
        case ("agentWork", _): .agentWork
        case ("activity", _): .activity
        case ("agentActivity", let id?): .agentActivity(id)
        case ("reviews", _): .reviews
        case ("pulse", _): .pulse
        case ("dashboard", let id?): .dashboard(id)
        default: nil
        }
    }

    static let simplePages: [(String, SettingsPage)] = [
        ("teams", .teams), ("members", .members), ("integrations", .integrations), ("preferences", .preferences), ("account", .account),
        ("auditLog", .auditLog), ("labels", .labels), ("api", .api), ("templates", .templates), ("emoji", .emoji), ("ai", .ai), ("usage", .usage),
        ("agent", .agent), ("agentPersonal", .agentPersonal), ("imports", .imports), ("workspace", .workspace), ("notifications", .notifications),
        ("automations", .automations), ("agents", .agents), ("projects", .projects), ("releases", .releases), ("security", .security), ("asks", .asks),
        ("workspaceSecurity", .workspaceSecurity), ("pulse", .pulse), ("identity", .identity), ("codeReviews", .codeReviews),
        ("mcpConnectors", .mcpConnectors), ("services", .services), ("advanced", .advanced),
    ]

    private static func settings(_ p: SettingsPage) -> String {
        if case .team(let id) = p { return "team:\(id)" }
        return simplePages.first { $0.1 == p }?.0 ?? "teams"
    }

    private static func settingsPage(_ s: String) -> SettingsPage? {
        if s.hasPrefix("team:") { return .team(String(s.dropFirst(5))) }
        return simplePages.first { $0.0 == s }?.1
    }
}
