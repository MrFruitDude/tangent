import Foundation

// Documents: the Documents page's lists, a page's place and sub-pages, editing, moving, detaching,
// sharing, following, comments on a page (inline or not), search, and `@` references to pages.
// The server checks every rule again (server/src/documents.rs); these only keep the UI from
// offering what it would refuse.

extension Workspace {
    // MARK: Pages and their tree

    /// A page's ancestors, its top page first (the page itself left out).
    public func ancestors(ofDocument id: String) -> [Document] {
        var out: [Document] = []
        var cur = documents[id]?.parentId
        var seen = Set<String>()
        while let p = cur, let d = documents[p], seen.insert(p).inserted {
            out.insert(d, at: 0)
            cur = d.parentId
        }
        return out
    }

    /// The page a sub-page lives with (the page itself for a top page).
    public func topPage(of id: String) -> Document? {
        ancestors(ofDocument: id).first ?? documents[id]
    }

    /// Where a page lives: its top page's place.
    public func place(ofDocument id: String) -> DocumentPlace {
        topPage(of: id)?.place ?? .personal
    }

    /// A page's sub-pages, in order.
    public func subPages(of id: String) -> [Document] {
        documents.values.filter { $0.parentId == id }.sorted { ($0.sortOrder, $0.createdAt) < ($1.sortOrder, $1.createdAt) }
    }

    /// The page's sub-pages, theirs and so on (not the page itself).
    public func descendants(ofDocument id: String) -> Set<String> {
        var found = Set<String>(), queue = [id]
        while let next = queue.popLast() {
            for d in documents.values where d.parentId == next && found.insert(d.id).inserted { queue.append(d.id) }
        }
        return found
    }

    /// Which level a page is on: 1 for a top page.
    public func level(ofDocument id: String) -> Int { ancestors(ofDocument: id).count + 1 }

    /// How many levels of sub-pages a page has below it (0: none).
    public func height(ofDocument id: String) -> Int {
        let kids = subPages(of: id)
        return kids.isEmpty ? 0 : 1 + (kids.map { height(ofDocument: $0.id) }.max() ?? 0)
    }

    /// Whether another sub-page fits under `id` (pages nest at most five levels).
    public func canAddSubPage(under id: String) -> Bool {
        level(ofDocument: id) < Document.maxDepth && canEditDocument(id)
    }

    /// Top pages that live at `place`, in order (a project's, an initiative's, an issue's pages).
    public func documents(at place: DocumentPlace) -> [Document] {
        documents.values.filter { $0.parentId == nil && $0.place == place }.sorted { ($0.sortOrder, $0.createdAt) < ($1.sortOrder, $1.createdAt) }
    }

    /// The Documents page's lists, top pages only (their sub-pages nest under them):
    /// - Recent: all visible trees, including issue, project, team and initiative documents;
    /// - My documents: my private pages;
    /// - Shared with me: pages someone else shared with me directly;
    /// - Workspace: pages for everyone in the workspace.
    public func documents(in tab: DocumentsTab) -> [Document] {
        let me = meId
        let all: [Document]
        switch tab {
        case .recent:
            // The replica contains only visible documents. A directly shared page
            // can be visible even when its parent is outside the replica.
            all = documents.values.filter { $0.parentId.flatMap { documents[$0] } == nil }
        case .mine:
            all = documents.values.filter { $0.parentId == nil && $0.place == .personal && $0.creatorId == me }
        case .shared:
            let shared = Set(documentShares.values.filter { $0.userId == me }.map(\.documentId))
            // A shared page shows once, at the highest shared level.
            all = documents.values.filter { d in
                shared.contains(d.id) && d.creatorId != me && !ancestors(ofDocument: d.id).contains { shared.contains($0.id) }
            }
        case .workspace:
            all = documents.values.filter { $0.parentId == nil && $0.place == .workspace }
        }
        return all.sorted { $0.updatedAt > $1.updatedAt }
    }

    /// A page and its sub-pages as indented rows (depth 0 for the page), in tree order.
    public func tree(of id: String, depth: Int = 0) -> [(document: Document, depth: Int)] {
        guard let d = documents[id] else { return [] }
        return [(d, depth)] + subPages(of: id).flatMap { tree(of: $0.id, depth: depth + 1) }
    }

    /// A short name of where a page lives: "Private", "Workspace", a team, project, initiative or issue.
    public func placeTitle(_ place: DocumentPlace) -> String {
        switch place {
        case .personal: "Private"
        case .workspace: "Workspace"
        case .team(let id): teams[id]?.name ?? "Team"
        case .project(let id): projects[id]?.name ?? "Project"
        case .initiative(let id): initiatives[id]?.name ?? "Initiative"
        case .issue(let id): issues[id].map { identifier($0) } ?? "Issue"
        }
    }

    // MARK: Rights (the server's `documents::rights`)

    private func creators(ofDocument id: String) -> Set<String> {
        Set(([documents[id]] + ancestors(ofDocument: id).map(Optional.some)).compactMap { $0?.creatorId })
    }

    /// The share with me on the page or its nearest ancestor.
    public func myShare(ofDocument id: String) -> DocumentShare? {
        guard let me = meId else { return nil }
        for d in [documents[id]].compactMap({ $0 }) + ancestors(ofDocument: id).reversed() {
            if let s = documentShares.values.first(where: { $0.documentId == d.id && $0.userId == me }) { return s }
        }
        return nil
    }

    /// Whether I am in the audience of a place (the replica only holds places I can see).
    public func seesPlace(_ place: DocumentPlace) -> Bool {
        switch place {
        case .personal: false
        case .workspace: me?.isGuest == false
        case .team(let t): teams[t].map { !($0.isPrivate || me?.isGuest == true) || isMember(meId ?? "", of: t) } ?? false
        case .project(let p): projects[p] != nil
        case .initiative(let i): initiatives[i] != nil && me?.isGuest == false
        case .issue(let i): issues[i] != nil
        }
    }

    /// Creators and edit shares always; the place's people by default; view shares never.
    public func canEditDocument(_ id: String) -> Bool {
        guard documents[id] != nil, let me = meId else { return false }
        if creators(ofDocument: id).contains(me) { return true }
        if myShare(ofDocument: id)?.access == .edit { return true }
        return seesPlace(place(ofDocument: id))
    }

    /// Editors share a page; guests only their own pages.
    public func canShareDocument(_ id: String) -> Bool {
        guard canEditDocument(id) else { return false }
        return me?.isGuest != true || creators(ofDocument: id).contains(meId ?? "")
    }

    /// Moving a page (its place or parent) changes who sees it: editors, guests only their own.
    public func canMoveDocument(_ id: String) -> Bool { canShareDocument(id) }

    /// Places I can put a page: private, the workspace (not for guests), my teams, projects,
    /// and initiatives.
    public func placeChoices() -> [DocumentPlace] {
        var out: [DocumentPlace] = [.personal]
        if me?.isGuest == false { out.append(.workspace) }
        out += sortedTeams.filter { seesPlace(.team($0.id)) }.map { .team($0.id) }
        out += projects.values.filter(\.isLive).sorted { $0.name < $1.name }.map { .project($0.id) }
        if me?.isGuest == false { out += initiatives.values.sorted { $0.name < $1.name }.map { .initiative($0.id) } }
        return out
    }

    // MARK: Create, edit, move

    /// Creates a page at `place`, or under `parentId` (where it lives with its parent).
    @discardableResult
    public func createDocument(title: String, body: String = "", place: DocumentPlace = .personal, parentId: String? = nil) -> String? {
        let title = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty else { return nil }
        if let parentId, !canAddSubPage(under: parentId) { return nil }
        let id = makeId()
        var data: Row = ["title": .string(title), "body": .string(body)]
        if let parentId {
            data["parent_id"] = .string(parentId)
        } else {
            for (k, v) in place.fields where v != .null && v != .bool(false) { data[k] = v }
        }
        let maxOrder = documents.values.map(\.sortOrder).max() ?? 0
        data["sort_order"] = .number(maxOrder + 1)
        submit([Mutation(entity: Document.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: Document.entity, id: id, ["creator_id": .from(meId), "created_at": stamp, "updated_at": stamp])
        return id
    }

    public func updateDocument(_ id: String, _ fields: Row) {
        guard documents[id] != nil, canEditDocument(id), !fields.isEmpty else { return }
        submit([Mutation(entity: Document.entity, id: id, kind: "update", data: fields)])
        overwriteLocal(entity: Document.entity, id: id, ["updated_at": stamp, "updated_by": .from(meId)])
    }

    public func renameDocument(_ id: String, _ title: String) {
        let t = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty, t != documents[id]?.title else { return }
        updateDocument(id, ["title": .string(t)])
    }

    /// Writes a page's body outside its editor (an inline-comment quote saving unsaved text,
    /// automation). Like the editor's save it names a base revision, so the server merges it
    /// with what co-editors wrote since instead of replacing their text (DOC-07).
    public func setDocumentBody(_ id: String, _ body: String) {
        guard let d = documents[id], body != d.body else { return }
        saveDocumentBody(id, body, baseRevision: pendingBodyBase(id) ?? d.revision)
    }

    /// The base revision of my latest body write still in flight. The replica shows that
    /// write, so a new body builds on it; the server follows my own submissions after that base.
    func pendingBodyBase(_ id: String) -> Int? {
        store.outbox().last { $0.entity == Document.entity && $0.id == id && $0.data["body"] != nil }?.data["base_revision"]?.int
    }

    /// Moves a top page to another place (who sees it changes with it).
    public func moveDocument(_ id: String, to place: DocumentPlace) {
        guard let d = documents[id], d.parentId == nil, d.place != place, canMoveDocument(id) else { return }
        updateDocument(id, place.fields)
    }

    /// Pages `id` can move under: not itself or its sub-pages, and only where its levels still fit.
    public func parentCandidates(forDocument id: String) -> [Document] {
        var blocked = descendants(ofDocument: id)
        blocked.insert(id)
        let needed = height(ofDocument: id) + 1
        return documents.values.filter { d in
            !blocked.contains(d.id) && d.id != documents[id]?.parentId && level(ofDocument: d.id) + needed <= Document.maxDepth && canEditDocument(d.id)
        }.sorted { $0.title.localizedCaseInsensitiveCompare($1.title) == .orderedAscending }
    }

    /// The page menu's "Move to…": under another page (it then lives where that page lives).
    public func reparentDocument(_ id: String, under parentId: String) {
        guard canMoveDocument(id), parentCandidates(forDocument: id).contains(where: { $0.id == parentId }) else { return }
        updateDocument(id, ["parent_id": .string(parentId)])
        // Locally as the server does it: a sub-page keeps no place of its own.
        overwriteLocal(entity: Document.entity, id: id, DocumentPlace.personal.fields)
    }

    /// The page menu's "Detach": a top page again, where its old top page lives.
    public func detachDocument(_ id: String) {
        guard documents[id]?.parentId != nil, canMoveDocument(id) else { return }
        let place = place(ofDocument: id)
        updateDocument(id, ["parent_id": .null])
        overwriteLocal(entity: Document.entity, id: id, place.fields)
    }

    /// Deletes a page and its sub-pages.
    public func deleteDocument(_ id: String) {
        guard documents[id] != nil, canEditDocument(id) else { return }
        submit([Mutation(entity: Document.entity, id: id, kind: "delete")])
    }

    // MARK: Sharing

    public func shares(ofDocument id: String) -> [DocumentShare] {
        documentShares.values.filter { $0.documentId == id }.sorted { $0.createdAt < $1.createdAt }
    }

    /// People a page can still be shared with: active people who are not its creator or already on it.
    public func shareCandidates(forDocument id: String) -> [User] {
        let taken = Set(shares(ofDocument: id).map(\.userId)).union([documents[id]?.creatorId].compactMap { $0 })
        return sortedUsers.filter { $0.active && !taken.contains($0.id) }
    }

    @discardableResult
    public func shareDocument(_ id: String, with userId: String, access: DocumentAccess = .edit) -> String? {
        guard canShareDocument(id), !shares(ofDocument: id).contains(where: { $0.userId == userId }) else { return nil }
        let sid = makeId()
        submit([Mutation(entity: DocumentShare.entity, id: sid, kind: "create", data: [
            "document_id": .string(id), "user_id": .string(userId), "access": .string(access.rawValue),
        ])])
        patchLocal(entity: DocumentShare.entity, id: sid, ["creator_id": .from(meId), "created_at": stamp])
        return sid
    }

    public func setShareAccess(_ shareId: String, _ access: DocumentAccess) {
        guard let s = documentShares[shareId], s.access != access, canShareDocument(s.documentId) else { return }
        submit([Mutation(entity: DocumentShare.entity, id: shareId, kind: "update", data: ["access": .string(access.rawValue)])])
    }

    /// Removes a share: anyone who may share the page, or the person it was shared with.
    public func removeShare(_ shareId: String) {
        guard let s = documentShares[shareId], canShareDocument(s.documentId) || s.userId == meId else { return }
        submit([Mutation(entity: DocumentShare.entity, id: shareId, kind: "delete")])
    }

    // MARK: Following

    public func documentFollowers(_ id: String) -> [User] {
        documentSubscriptions.values.filter { $0.documentId == id }.sorted { $0.createdAt < $1.createdAt }.compactMap { users[$0.userId] }
    }

    public func followsDocument(_ id: String, userId: String? = nil) -> Bool {
        let who = userId ?? meId
        return documentSubscriptions.values.contains { $0.documentId == id && $0.userId == who }
    }

    /// Follow or stop following (me by default, or a teammate who sees the page).
    public func setFollowingDocument(_ id: String, _ on: Bool, userId: String? = nil) {
        guard let who = userId ?? meId, documents[id] != nil else { return }
        if on, !followsDocument(id, userId: who) {
            let sid = makeId()
            submit([Mutation(entity: DocumentSubscription.entity, id: sid, kind: "create", data: ["document_id": .string(id), "user_id": .string(who)])])
            patchLocal(entity: DocumentSubscription.entity, id: sid, ["created_at": stamp])
        } else if !on {
            let muts = documentSubscriptions.values.filter { $0.documentId == id && $0.userId == who }.map { Mutation(entity: DocumentSubscription.entity, id: $0.id, kind: "delete") }
            if !muts.isEmpty { submit(muts) }
        }
    }

    // MARK: Comments on a page

    /// A page's threads, oldest first; resolved ones only when asked for.
    public func documentThreads(_ id: String, includeResolved: Bool = false) -> [Comment] {
        comments.values.filter { $0.documentId == id && $0.parentId == nil && (includeResolved || !$0.isResolved) }.sorted { $0.createdAt < $1.createdAt }
    }

    public func resolvedThreadCount(ofDocument id: String) -> Int {
        comments.values.filter { $0.documentId == id && $0.parentId == nil && $0.isResolved }.count
    }

    @discardableResult
    public func addDocumentComment(_ id: String, body: String, quote: String? = nil, offset: Int = 0) -> String? {
        let body = body.trimmingCharacters(in: .whitespacesAndNewlines)
        guard documents[id] != nil, !body.isEmpty else { return nil }
        var data: Row = ["document_id": .string(id), "body": .string(body)]
        if let quote {
            guard !quote.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, documents[id]?.body.contains(quote) == true else { return nil }
            data["anchor_quote"] = .string(quote)
            data["anchor_offset"] = .number(Double(offset))
        }
        let cid = makeId()
        submit([Mutation(entity: Comment.entity, id: cid, kind: "create", data: data)])
        patchLocal(entity: Comment.entity, id: cid, ["user_id": .from(meId), "created_at": stamp])
        return cid
    }

    /// The page's open inline threads with where each quote is in the body now.
    public func documentAnchors(_ id: String) -> [(comment: Comment, range: NSRange?)] {
        let text = documents[id]?.body ?? ""
        return documentThreads(id).filter(\.isInline).map { c in
            (c, InlineAnchor.locate(quote: c.anchorQuote ?? "", offset: c.anchorOffset ?? 0, in: text))
        }
    }

    /// The quote and offset for a comment on selected text of the page (saving unsaved edits first).
    public func documentQuote(_ id: String, liveText: String?, range: NSRange) -> (quote: String, offset: Int)? {
        guard let saved = documents[id]?.body else { return nil }
        let text = liveText ?? saved
        guard range.length > 0, range.location + range.length <= (text as NSString).length else { return nil }
        let quote = (text as NSString).substring(with: range)
        guard !quote.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        if text != saved { setDocumentBody(id, text) }
        return (quote, range.location)
    }

    // MARK: Search and references

    /// Pages matching a query: exact title, title prefix, title contains, body contains, then fuzzy.
    public func searchDocuments(_ query: String, limit: Int = 50) -> [Document] {
        let titled = Self.rank(query, documents.values, name: \.title, detail: \.body)
        let q = SearchQuery(query)
        guard !q.isEmpty, let found = matches(TextQuery(q))?.documents else { return Array(titled.prefix(limit)) }
        let shown = Set(titled.map(\.id))
        let inText = found.filter { $0.value.terms.count == q.terms.count && $0.value.phrases.count == q.phrases.count && !shown.contains($0.key) }
            .compactMap { documents[$0.key] }.sorted { ($0.updatedAt, $0.id) > ($1.updatedAt, $1.id) }
        return Array((titled + inText).prefix(limit))
    }

    nonisolated public static let documentLinkPrefix = "tangent://document/"

    nonisolated public static func documentLink(_ id: String) -> String { documentLinkPrefix + id }

    /// The page a `tangent://document/<id>` link names.
    nonisolated public static func documentId(fromLink url: URL) -> String? {
        guard url.scheme == "tangent", url.host == "document" else { return nil }
        return url.pathComponents.dropFirst().first
    }

    /// Where a page is referenced: issues, other pages and comments whose text links to it.
    public func references(toDocument id: String) -> [DocumentReference] {
        let needle = Self.documentLink(id)
        var out: [DocumentReference] = []
        if isLean {
            // The server looks; a comment that links here is listed as the issue or page it is on.
            guard let found = matches(TextQuery(containing: needle)) else { return [] }
            for i in found.issues.keys.sorted() where issues[i] != nil { out.append(.issue(i)) }
            for d in found.documents.keys.sorted() where d != id && documents[d] != nil { out.append(.document(d)) }
            return out
        }
        for i in issues.values where i.description.contains(needle) { out.append(.issue(i.id)) }
        for d in documents.values where d.id != id && d.body.contains(needle) { out.append(.document(d.id)) }
        for c in comments.values where c.body.contains(needle) { out.append(.comment(c.id)) }
        return out
    }
}

/// Something that links to a page (DOC-14).
public enum DocumentReference: Hashable, Sendable {
    case issue(String), document(String), comment(String)
}

extension MarkdownEditing {
    /// Pages whose title matches the typed `@query`, best first: title start, a word start, then
    /// contains. An empty query lists the most recently edited.
    public static func pages(_ documents: [Document], matching query: String, limit: Int = 5) -> [Document] {
        let q = query.lowercased()
        let ranked: [(Int, Document)] = documents.compactMap { d in
            let t = d.title.lowercased()
            if q.isEmpty || t.hasPrefix(q) { return (0, d) }
            if t.contains(" " + q) { return (1, d) }
            if t.contains(q) { return (2, d) }
            return nil
        }
        return ranked.sorted { $0.0 != $1.0 ? $0.0 < $1.0 : $0.1.updatedAt > $1.1.updatedAt }.prefix(limit).map(\.1)
    }

    /// Replaces the typed `@query` with a link to the page and a trailing space.
    public static func pageReference(_ text: String, range: NSRange, documentId: String, title: String) -> MarkdownEdit {
        let clean = title.replacingOccurrences(of: "[", with: "(").replacingOccurrences(of: "]", with: ")")
        let insert = "[\(clean)](\(Workspace.documentLinkPrefix)\(documentId)) "
        let out = (text as NSString).replacingCharacters(in: range, with: insert)
        return MarkdownEdit(out, NSRange(location: range.location + (insert as NSString).length, length: 0))
    }

    /// Page ids a Markdown text links to, in order of first appearance.
    public static func referencedDocumentIds(_ markdown: String) -> [String] {
        var out: [String] = []
        var rest = markdown[...]
        while let r = rest.range(of: "](" + Workspace.documentLinkPrefix) {
            let after = rest[r.upperBound...]
            let id = after.prefix { $0.isLetter || $0.isNumber || $0 == "-" || $0 == "_" }
            if !id.isEmpty, !out.contains(String(id)) { out.append(String(id)) }
            rest = after
        }
        return out
    }
}
