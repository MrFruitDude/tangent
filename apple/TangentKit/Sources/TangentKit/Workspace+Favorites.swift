import Foundation

/// Favorite folders (NAV-03) and favorites of team pages (NAV-02). Folders are favorites of
/// kind `.folder`; a favorite's `folderId` files it inside one. Folders do not nest.
@MainActor
extension Workspace {
    /// One row of the favorites tree: a favorite, and for a folder the favorites inside it.
    public struct FavoriteNode: Identifiable, Equatable {
        public var favorite: Favorite
        public var children: [Favorite]
        public var id: String { favorite.id }
    }

    /// My favorites as the sidebar shows them: top-level items in order, folders with their
    /// contents. A favorite whose folder is gone shows at the top level.
    public var favoriteTree: [FavoriteNode] {
        let all = myFavorites
        let folders = Set(all.filter { $0.kind == .folder }.map(\.id))
        return all.filter { $0.folderId.map { !folders.contains($0) } ?? true }
            .map { f in
                FavoriteNode(favorite: f, children: f.kind == .folder ? all.filter { $0.folderId == f.id && $0.kind != .folder } : [])
            }
    }

    /// Every favorite that leads somewhere (not folders), in tree order: what the favorites
    /// picker lists.
    public var favoriteTargets: [Favorite] {
        favoriteTree.flatMap { $0.favorite.kind == .folder ? $0.children : [$0.favorite] }
    }

    @discardableResult
    public func createFavoriteFolder(name: String) -> String? {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !n.isEmpty else { return nil }
        let id = makeId()
        let order = (myFavorites.filter { $0.folderId == nil }.map(\.sortOrder).max() ?? 0) + 1
        submit([Mutation(entity: Favorite.entity, id: id, kind: "create",
                         data: ["kind": .string(FavoriteKind.folder.rawValue), "target_id": .string(id), "name": .string(n), "sort_order": .number(order)])])
        patchLocal(entity: Favorite.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        return id
    }

    public func renameFavoriteFolder(_ id: String, to name: String) {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !n.isEmpty, favorites[id]?.kind == .folder else { return }
        submit([Mutation(entity: Favorite.entity, id: id, kind: "update", data: ["name": .string(n)])])
    }

    /// Drags a favorite into a folder (at its end, or before `index`), or out of it with nil
    /// (to the end of the top level).
    public func fileFavorite(_ id: String, in folderId: String?, at index: Int? = nil) {
        guard let f = favorites[id], f.kind != .folder || folderId == nil else { return }
        if let folderId, favorites[folderId]?.kind != .folder { return }
        let siblings = myFavorites.filter { $0.folderId == folderId && $0.id != id }
        let order: Double
        if let index, siblings.indices.contains(index) {
            let after = siblings[index].sortOrder
            let before = index > 0 ? siblings[index - 1].sortOrder : after - 2
            order = (before + after) / 2
        } else {
            order = (siblings.map(\.sortOrder).max() ?? 0) + 1
        }
        submit([Mutation(entity: Favorite.entity, id: id, kind: "update", data: ["folder_id": .from(folderId), "sort_order": .number(order)])])
    }

    /// Deletes a folder; what was in it goes back to the top level (the server does the same).
    public func deleteFavoriteFolder(_ id: String) {
        guard favorites[id]?.kind == .folder else { return }
        for child in myFavorites where child.folderId == id {
            overwriteLocal(entity: Favorite.entity, id: child.id, ["folder_id": .null])
        }
        submit([Mutation(entity: Favorite.entity, id: id, kind: "delete")])
    }

    /// The cycle a rolling cycle favorite points at today.
    public func cycle(for page: FavoritePage.TeamPage, team: String, now: Date = Date()) -> Cycle? {
        switch page {
        case .currentCycle: currentCycle(team: team, now: now)
        case .upcomingCycle: nextCycle(team: team, now: now)
        default: nil
        }
    }

    /// Issues assigned to one person, open first then by priority (their profile page).
    public func assignedIssues(_ userId: String) -> [Issue] {
        issues.values.filter { $0.assigneeId == userId && $0.archivedAt == nil }
            .sorted { a, b in
                let ca = states[a.stateId]?.type.isClosed ?? false, cb = states[b.stateId]?.type.isClosed ?? false
                if ca != cb { return !ca }
                return (a.priority.rank, a.number ?? 0) < (b.priority.rank, b.number ?? 0)
            }
    }
}

// MARK: - Folder name prompt

/// The name prompt for a favorites folder: a new one (`folderId == nil`, optionally filing a
/// favorite into it) or a rename. The Mac shows it in a sheet owned by the window, so it opens
/// whether or not the sidebar shows any favorites yet.
public struct FavoriteFolderPrompt: Identifiable, Equatable, Sendable {
    public var folderId: String?
    public var name: String
    /// A favorite to file into the new folder once it exists.
    public var filing: String?
    public var id: String { folderId ?? "new" }

    public init(folderId: String?, name: String, filing: String? = nil) {
        self.folderId = folderId; self.name = name; self.filing = filing
    }

    public var title: String { folderId == nil ? "New favorites folder" : "Rename folder" }
    public var action: String { folderId == nil ? "Create" : "Rename" }
    /// A blank name does nothing, so the button is off and the prompt stays open.
    public var canCommit: Bool { !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
}

extension Workspace {
    /// Creates or renames the folder the prompt describes, and files its favorite into a new
    /// one. Returns the folder id, or nil when the name is blank (nothing is sent).
    @discardableResult
    public func commitFolderPrompt(_ p: FavoriteFolderPrompt) -> String? {
        guard p.canCommit else { return nil }
        if let id = p.folderId {
            guard favorites[id]?.kind == .folder else { return nil }
            renameFavoriteFolder(id, to: p.name)
            return id
        }
        guard let id = createFavoriteFolder(name: p.name) else { return nil }
        if let f = p.filing { fileFavorite(f, in: id) }
        return id
    }

    /// The command menu's documents scope (`d `, KEY-03): the most recently edited pages when
    /// nothing is typed, else the pages whose title or text match.
    public func paletteDocuments(_ query: String, limit: Int = 40) -> [Document] {
        let q = query.trimmingCharacters(in: .whitespaces)
        if q.isEmpty { return documents.values.sorted { ($0.updatedAt, $0.id) > ($1.updatedAt, $1.id) }.prefix(limit).map { $0 } }
        return searchDocuments(q, limit: limit)
    }
}
