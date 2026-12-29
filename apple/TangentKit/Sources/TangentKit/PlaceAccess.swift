import Foundation

/// A place in the app without its ids. The app's `Destination` (Shared/AppModel.swift) maps
/// every case onto one of these, so `AppModel.go` can check any request in one place.
public enum PlaceKind: String, CaseIterable, Sendable {
    case inbox, myIssues, drafts, search
    /// A team's own pages: issues, triage, cycles, archive, home, its projects, views and automations.
    case team
    /// One issue list, cycle, project, label, profile, page or initiative the person can already see.
    case item
    case projects            // every project in the workspace
    case views               // workspace views, with "New view" and Dashboards
    case dashboard
    case documents
    case initiatives
    case home                // the workspace home
    case linearFeed
    case agentWork
    case activity            // what agents did
    case reviews
    case pulse
    case customers           // the customers list and a customer's page
    case releases            // pipelines and releases
    case automations         // workspace automations and one automation
    case settings
}

/// What `AppModel.go` does with a request.
public enum PlaceAccess: Equatable, Sendable {
    /// Open it.
    case open
    /// Open it as asked, but the person's own row has not loaded yet: check again when it does.
    case wait
    /// Not for this person: open `MemberRules.fallback` instead.
    case redirect
}

extension MemberRules {
    /// Workspace-wide places that guests never reach (MEM-13). Their team's pages, their own
    /// pages and items they can already see stay open; the server hides the rest anyway.
    public static let guestClosedPlaces: Set<PlaceKind> = [.views, .dashboard, .home, .reviews, .linearFeed, .agentWork, .activity, .customers, .releases, .automations]

    /// Whether `me` may open `place` (for `.settings`, the page named `settingsPage`). While `me`
    /// is unknown a place that depends on the role is opened as asked and checked again later, so
    /// someone whose row is still loading is not sent to Preferences by mistake.
    public static func access(_ place: PlaceKind, settingsPage: String? = nil, me: User?) -> PlaceAccess {
        let restricted = place == .settings ? !accountSettingsPages.contains(settingsPage ?? "") && settingsPage != "members"
                                            : guestClosedPlaces.contains(place)
        guard restricted else { return .open }
        guard let me else { return .wait }
        if place == .settings { return maySeeSettings(settingsPage ?? "", me: me) ? .open : .redirect }
        return seesWorkspaceWide(me) ? .open : .redirect
    }

    /// Where a refused request lands: Preferences for a settings page, else the inbox.
    public static func fallback(for place: PlaceKind) -> (place: PlaceKind, settingsPage: String?) {
        place == .settings ? (.settings, "preferences") : (.inbox, nil)
    }
}

extension ChordAction {
    /// The place a G sequence opens (`settingsPage` for G then S), as `runChord` sends it to
    /// `AppModel.go`. Pickers (O) and relation marks (M) open no page by themselves: what is
    /// picked goes through `AppModel.go` too.
    public var landing: (place: PlaceKind, settingsPage: String?)? {
        switch self {
        case .goInbox: (.inbox, nil)
        case .goMyIssues: (.myIssues, nil)
        case .goTriage, .goActive, .goBacklog, .goAllIssues, .goBoard, .goCycles, .goArchive: (.team, nil)
        case .goCurrentCycle, .goUpcomingCycle: (.item, nil)
        case .goProjects: (.projects, nil)
        case .goViews: (.views, nil)
        case .goSettings: (.settings, "teams")
        case .goDrafts: (.drafts, nil)
        case .goCustomers: (.customers, nil)
        case .goReviews: (.reviews, nil)
        case .openCustomer, .openReview, .openRecent, .openFavorite, .openProject, .openTeam, .openUser, .openLabel, .openView,
             .openWorkspace, .markBlockedBy, .markBlocking, .markRelated, .markDuplicate, .workOnIssue: nil
        }
    }
}

/// What Settings › Usage shows (MEM-07): its range menus, chart and Export are an owner's;
/// everyone else who reaches the page by address gets a note instead of controls the server
/// refuses.
public enum UsagePageMode: Equatable, Sendable {
    case loading
    case controls
    case ownersOnly

    public static func of(_ me: User?) -> UsagePageMode {
        guard let me else { return .loading }
        return MemberRules.holdsBilling(me) ? .controls : .ownersOnly
    }
}
