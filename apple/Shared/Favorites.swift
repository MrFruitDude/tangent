import SwiftUI
import TangentKit

/// Favorites: pages, teams, projects, views, cycles, issues, labels, customers, documents,
/// initiatives, dashboards, releases and pull requests one person pins to the
/// top of their sidebar, optionally filed in folders. The kit stores them; this maps them to
/// places in the app.
extension AppModel {
    /// What the star in the header favorites: the open issue, else the current page. A team's
    /// Active or Backlog tab, or its board, is a page of its own (NAV-02).
    var favoriteHere: (FavoriteKind, String)? {
        if let id = openIssueId { return (.issue, id) }
        #if os(macOS)
        // My pull requests: the one whose details show beside the list.
        if destination == .reviews, let id = ReviewsUI.shared.selected { return (.pullRequest, id) }
        #endif
        if case .team(let id) = destination {
            switch scope {
            case .active: return (.page, FavoritePage.team(id, .active).targetId)
            case .backlog: return (.page, FavoritePage.team(id, .backlog).targetId)
            default: if display.layout == .board { return (.page, FavoritePage.team(id, .board).targetId) }
            }
        }
        return Self.favoriteTarget(destination)
    }

    static func favoriteTarget(_ d: Destination) -> (FavoriteKind, String)? {
        switch d {
        case .inbox: (.page, "inbox")
        case .myIssues: (.page, "mine")
        case .projects(nil): (.page, "projects")
        case .views(nil): (.page, "views")
        case .drafts: (.page, "drafts")
        case .team(let id): (.team, id)
        case .project(let id): (.project, id)
        case .view(let id): (.view, id)
        case .cycle(let id): (.cycle, id)
        case .label(let id): (.label, id)
        case .customer(let id): (.customer, id)
        case .customers: (.page, "customers")
        case .document(let id): (.document, id)
        case .initiative(let id): (.initiative, id)
        case .dashboard(let id): (.dashboard, id)
        case .release(let id): (.release, id)
        default: nil
        }
    }

    var isFavoriteHere: Bool {
        guard let (kind, id) = favoriteHere else { return false }
        return workspace.favorite(kind, id) != nil
    }

    func toggleFavoriteHere() {
        guard let (kind, id) = favoriteHere else { return }
        workspace.toggleFavorite(kind, id)
    }

    /// Where a favorite leads. Issues open over their team's list; folders lead nowhere.
    func destination(of f: Favorite) -> Destination? {
        switch f.kind {
        case .page:
            switch FavoritePage(targetId: f.targetId) {
            case .workspace("inbox")?: return .inbox
            case .workspace("mine")?: return .myIssues
            case .workspace("projects")?: return .projects(nil)
            case .workspace("views")?: return .views(nil)
            case .workspace("drafts")?: return .drafts
            case .workspace("customers")?: return workspace.customersEnabled ? .customers : nil
            case .team(let t, let page)?:
                guard workspace.teams[t] != nil else { return nil }
                switch page {
                case .all, .active, .backlog, .board: return .team(t)
                // A rolling cycle: whichever cycle is current (or next) today, else the cycles page.
                case .currentCycle, .upcomingCycle: return workspace.cycle(for: page, team: t).map { .cycle($0.id) } ?? .cycles(t)
                }
            default: return nil
            }
        case .team: return .team(f.targetId)
        case .project: return .project(f.targetId)
        case .view: return .view(f.targetId)
        case .cycle: return .cycle(f.targetId)
        case .issue: return workspace.issues[f.targetId].map { .team($0.teamId) }
        case .label: return workspace.labels[f.targetId] != nil ? .label(f.targetId) : nil
        case .customer: return workspace.customersEnabled && workspace.customers[f.targetId] != nil ? .customer(f.targetId) : nil
        case .folder: return nil
        case .document: return workspace.documents[f.targetId] != nil ? .document(f.targetId) : nil
        case .initiative: return workspace.initiativesEnabled && workspace.initiatives[f.targetId] != nil ? .initiative(f.targetId) : nil
        case .dashboard: return workspace.dashboards[f.targetId] != nil ? .dashboard(f.targetId) : nil
        case .release: return workspace.releases[f.targetId] != nil ? .release(f.targetId) : nil
        case .pullRequest: return workspace.pullRequests[f.targetId] != nil ? .reviews : nil
        }
    }

    func open(favorite f: Favorite) {
        guard let d = destination(of: f) else { return }
        if f.kind == .pullRequest, let pr = workspace.pullRequests[f.targetId] {
            openReview(repo: pr.repo, number: pr.number)
            return
        }
        if f.kind == .issue {
            if destination != d { go(d) }
            open(f.targetId)
            return
        }
        go(d)
        if f.kind == .team { scope = .all }
        if case .team(_, let page)? = FavoritePage(targetId: f.targetId), f.kind == .page {
            switch page {
            case .active: scope = .active
            case .backlog: scope = .backlog
            case .all: scope = .all
            case .board: scope = .all; setLayout(.board)
            case .currentCycle, .upcomingCycle: break
            }
        }
    }

    func isSelected(_ f: Favorite) -> Bool {
        if f.kind == .issue { return openIssueId == f.targetId }
        if f.kind == .pullRequest {
            #if os(macOS)
            return destination == .reviews && ReviewsUI.shared.selected == f.targetId
            #else
            return false
            #endif
        }
        guard openIssueId == nil, destination(of: f) == destination else { return false }
        if case .team(_, let page)? = FavoritePage(targetId: f.targetId), f.kind == .page {
            switch page {
            case .active: return scope == .active
            case .backlog: return scope == .backlog
            case .board: return scope == .all && display.layout == .board
            case .all: return scope == .all
            case .currentCycle, .upcomingCycle: return true
            }
        }
        if f.kind == .team { return scope == .all && display.layout != .board }
        return true
    }

    func favoriteTitle(_ f: Favorite) -> String {
        let ws = workspace
        switch f.kind {
        case .page:
            switch FavoritePage(targetId: f.targetId) {
            case .team(let t, let page)?: return "\(page.title) · \(ws.teams[t]?.key ?? "?")"
            default: return ["inbox": "Inbox", "mine": "My issues", "projects": "Projects", "views": "Views", "drafts": "Drafts", "customers": "Customers"][f.targetId] ?? f.targetId
            }
        case .team: return ws.teams[f.targetId]?.name ?? "Team"
        case .project: return ws.projects[f.targetId]?.name ?? "Project"
        case .view: return ws.views[f.targetId]?.name ?? "View"
        case .cycle: return ws.cycles[f.targetId]?.displayName ?? "Cycle"
        case .issue: return ws.issues[f.targetId].map { "\(ws.identifier($0)) \($0.title)" } ?? "Issue"
        case .label: return ws.labels[f.targetId].map(ws.labelPath) ?? "Label"
        case .customer: return ws.customers[f.targetId]?.name ?? "Customer"
        case .folder: return f.name ?? "Folder"
        case .document: return ws.documents[f.targetId].map { $0.title.isEmpty ? "Untitled" : $0.title } ?? "Page"
        case .initiative: return ws.initiatives[f.targetId]?.name ?? "Initiative"
        case .dashboard: return ws.dashboards[f.targetId]?.name ?? "Dashboard"
        case .release: return ws.releases[f.targetId].map { r in [ws.releasePipelines[r.pipelineId]?.name, r.name].compactMap { $0 }.joined(separator: " ") } ?? "Release"
        case .pullRequest: return ws.pullRequests[f.targetId].map { "\($0.title) \($0.reference)" } ?? "Pull request"
        }
    }

    /// Favorites the sidebar can open, in their saved order (folders opened).
    var sidebarFavorites: [Favorite] {
        workspace.favoriteTargets.filter { destination(of: $0) != nil }
    }

    /// The sidebar's tree: folders (kept even when empty) and favorites that lead somewhere.
    var sidebarFavoriteTree: [Workspace.FavoriteNode] {
        workspace.favoriteTree.compactMap { node in
            if node.favorite.kind == .folder {
                var n = node
                n.children = node.children.filter { destination(of: $0) != nil }
                return n
            }
            return destination(of: node.favorite) == nil ? nil : node
        }
    }
}
