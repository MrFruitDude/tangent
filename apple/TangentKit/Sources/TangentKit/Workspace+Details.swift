import Foundation

// Details: the text, comments, reactions, followed threads, captions and agent activity of one issue or page.
//
// They are most of a workspace's bytes and only matter once you open something, so the server
// keeps them and this device borrows them ("Lean sync" in docs/sync-protocol.md):
//
// - On disk: the ones you opened or are likely to open next, up to `detailLimit` bytes, least
//   recently used out first. Ops keep them current, so what is on disk is right as of `lastSeq`.
// - In memory: the ones something on screen holds, and the last few besides.
//
// Without lean sync (an older server) everything is here and every question below says so.

/// An issue or page whose details can be asked for.
public enum DetailRef: Hashable, Sendable {
    case issue(String), document(String)

    /// Names it in the store: "issues/<id>".
    var key: String {
        switch self {
        case .issue(let id): Issue.entity + "/" + id
        case .document(let id): Document.entity + "/" + id
        }
    }
    init?(entity: String, id: String) {
        switch entity {
        case Issue.entity: self = .issue(id)
        case Document.entity: self = .document(id)
        default: return nil
        }
    }
    init?(key: String) {
        guard let slash = key.firstIndex(of: "/") else { return nil }
        self.init(entity: String(key[..<slash]), id: String(key[key.index(after: slash)...]))
    }
    public var id: String { switch self { case .issue(let id), .document(let id): id } }
}

/// Whether an issue's or page's text and comments can be shown.
public enum DetailState: Equatable, Sendable {
    case ready
    /// On its way. Show a quiet placeholder: nothing is known about its text or comments yet.
    case loading
    /// It could not be read (offline, or no longer yours), in words for a person.
    case unavailable(String)
}

/// A detail on its way: ops that touch it are kept, and an answer older than `since` is refused.
struct Fetch: Sendable { var since: Int; var ops: [Op] = [] }

/// What `/api/details` answered, or a set made for tests.
struct DetailReply: Sendable {
    struct Item: Sendable { var ref: DetailRef; var rows: [String: [Row]] }
    var seq: Int
    var details: [Item]
    var missing: [DetailRef] = []
    var later: [DetailRef] = []
}

extension Workspace {
    /// The most the borrowed text and comments may take on disk.
    public static let detailLimit = 48 << 20
    /// How many stay in memory after nothing holds them, so going back is instant.
    static let residentLimit = 12

    /// Whether this device leaves text and comments on the server until they are needed.
    public var isLean: Bool { store.lean }

    // MARK: Asking

    /// Whether the text and comments of this issue or page are in memory. When not, its
    /// `description` or `body` is empty and it seems to have no comments: neither is true.
    public func hasDetail(_ ref: DetailRef) -> Bool {
        _ = detailRevision
        return !store.lean || resident[ref.key] != nil
    }

    public func detailState(_ ref: DetailRef) -> DetailState {
        if hasDetail(ref) { return .ready }
        return failures[ref.key].map(DetailState.unavailable) ?? .loading
    }

    /// Whether it can be shown at once: in memory, or on this disk.
    public func isAtHand(_ ref: DetailRef) -> Bool { !store.lean || resident[ref.key] != nil || cached[ref.key] != nil }

    /// Keeps a detail in memory for `holder` until `release`. True when it is there now, which
    /// it is whenever this disk has it; otherwise it is being fetched.
    @discardableResult
    public func hold(_ ref: DetailRef, by holder: UUID) -> Bool {
        // Noted without lean sync too: the next bootstrap can switch to it under an open page.
        holders[ref.key, default: []].insert(holder)
        return summon(ref)
    }

    /// `hold` without asking for it, for a caller that fetches it itself.
    func retain(_ ref: DetailRef, by holder: UUID) { holders[ref.key, default: []].insert(holder) }

    public func release(_ ref: DetailRef, by holder: UUID) {
        guard holders[ref.key]?.remove(holder) != nil, holders[ref.key]?.isEmpty == true else { return }
        holders[ref.key] = nil
        // Not evicted at once: a closing editor saves its text after this, and going back is common.
        trimResident()
    }

    /// Brings a detail into memory from this disk, or asks for it.
    @discardableResult
    public func summon(_ ref: DetailRef) -> Bool {
        guard store.lean else { return true }
        let key = ref.key, now = Date().timeIntervalSinceReferenceDate
        if resident[key] != nil { resident[key] = now; return true }
        guard cached[key] != nil else {
            if failures.removeValue(forKey: key) != nil { detailRevision &+= 1 }
            onNeedDetail?(ref)
            return false
        }
        cached[key]!.used = now
        store.touchDetail(key, used: now)
        admit(ref)
        trimResident()
        detailRevision &+= 1
        return true
    }

    /// A comment by id, wherever it is on this device: open, on disk, or just announced.
    public func comment(_ id: String) -> Comment? {
        if let c = comments[id] { return c }
        guard store.lean else { return nil }
        return passing.last { $0.id == id } ?? store.row(entity: Comment.entity, id: id).flatMap(Comment.init(row:))
    }

    // MARK: Which detail a row belongs to

    enum Place: Equatable {
        /// Part of the index: always here.
        case index
        case detail(String)
        /// Hangs off something this device doesn't have, so it belongs to some detail that isn't here.
        case elsewhere
    }

    private static let heavy: Set<String> = [Issue.entity, Document.entity, Comment.entity, Reaction.entity, ThreadSubscription.entity, MediaCaption.entity, AgentActivity.entity]
    /// The field that is left on the server.
    private static func textField(_ entity: String) -> String? { entity == Issue.entity ? "description" : entity == Document.entity ? "body" : nil }

    func place(_ entity: String, _ id: String, _ row: Row) -> Place {
        guard store.lean, Self.heavy.contains(entity) else { return .index }
        func of(_ field: String, _ entity: String) -> Place? { row[field]?.string.map { .detail(entity + "/" + $0) } }
        switch entity {
        case Issue.entity, Document.entity: return .detail(entity + "/" + id)
        case Comment.entity: return of("issue_id", Issue.entity) ?? of("document_id", Document.entity) ?? .index
        case MediaCaption.entity: return of("issue_id", Issue.entity) ?? .elsewhere
        case Reaction.entity, ThreadSubscription.entity:
            if let on = of("issue_id", Issue.entity) { return on }
            guard let comment = row["comment_id"]?.string else { return .index }
            guard let parent = current(Comment.entity, comment) else { return .elsewhere }
            return place(Comment.entity, comment, parent)
        default:
            guard let session = row["session_id"]?.string.flatMap({ current(AgentSession.entity, $0) }) else { return .elsewhere }
            return session["issue_id"]?.string.map { .detail(Issue.entity + "/" + $0) } ?? .index
        }
    }

    /// What of a row may be in memory: all of it, an issue without its text, or nothing.
    func visiblePart(_ entity: String, _ id: String, _ row: Row) -> Row? {
        switch place(entity, id, row) {
        case .index: return row
        case .elsewhere: return nil
        case .detail(let key):
            if resident[key] != nil { return row }
            guard let text = Self.textField(entity) else { return nil }
            return Self.withoutText(row, text)
        }
    }

    private static func withoutText(_ row: Row, _ field: String) -> Row {
        guard row[field] != nil else { return row }
        var row = row
        row[field] = nil
        row["body_ref"] = .bool(true)
        return row
    }

    // MARK: Taking in server rows

    /// Stores and shows one op's row.
    func take(_ op: Op) {
        let row = op.kind == "delete" ? nil : op.data
        guard store.lean, Self.heavy.contains(op.entity) else {
            if let row { store.put(entity: op.entity, id: op.id, row: row) } else { store.delete(entity: op.entity, id: op.id) }
            show(op.entity, op.id, row)
            return
        }
        let known = row ?? current(op.entity, op.id)
        let place = known.map { self.place(op.entity, op.id, $0) } ?? .elsewhere
        // A detail being fetched may have been read before this op: it is applied again then.
        for key in fetching.keys where place == .elsewhere || place == .detail(key) { fetching[key]?.ops.append(op) }

        guard let row else {
            store.delete(entity: op.entity, id: op.id)
            if let root = DetailRef(entity: op.entity, id: op.id) { drop(root.key) } else { store.deleteDetailRow(entity: op.entity, id: op.id) }
            show(op.entity, op.id, nil)
            return
        }
        switch place {
        case .index:
            store.put(entity: op.entity, id: op.id, row: row)
            show(op.entity, op.id, row)
        case .elsewhere:
            forgetEdit(op.entity, op.id)
        case .detail(let key):
            let detail = cached[key]
            // Already part of what was fetched, which may be ahead of the op stream.
            let old = detail.map { op.seq <= $0.seq } ?? false
            if let field = Self.textField(op.entity) {
                if !old {
                    store.put(entity: op.entity, id: op.id, row: Self.withoutText(row, field))
                    if detail != nil { keepText(key, op.entity, op.id, row, field) }
                }
                show(op.entity, op.id, old ? store.row(entity: op.entity, id: op.id) : row)
            } else if detail != nil {
                if !old {
                    store.putDetailRow(key, entity: op.entity, id: op.id, row: row)
                    cached[key]?.bytes = store.weighDetail(key)
                    show(op.entity, op.id, row)
                } else if let kept = store.row(entity: op.entity, id: op.id) {
                    show(op.entity, op.id, kept)
                } else {
                    // Deleted again before the detail was read.
                    show(op.entity, op.id, nil)
                }
            } else {
                forgetEdit(op.entity, op.id)
                if op.entity == Comment.entity, let c = Comment(row: row) { passing = passing.suffix(31) + [c] }
            }
        }
    }

    /// Keeps a root row's text with its detail. An archived issue's compact row has none.
    private func keepText(_ key: String, _ entity: String, _ id: String, _ row: Row, _ field: String) {
        if let text = row[field] { store.putDetailRow(key, entity: entity, id: id, row: [field: text]) }
        else if row["body_ref"] == nil { store.deleteDetailRow(entity: entity, id: id) }
        cached[key]?.bytes = store.weighDetail(key)
    }

    /// An issue or page made here is complete from the start: nobody else has added to it.
    func beginOwnDetail(_ m: Mutation) {
        guard store.lean, let ref = DetailRef(entity: m.entity, id: m.id) else { return }
        let now = Date().timeIntervalSinceReferenceDate
        store.beginDetail(ref.key, seq: 0, used: now)
        cached[ref.key] = .init(used: now, bytes: 0, seq: 0)
        resident[ref.key] = now
    }

    /// Takes in fetched details, with whatever changed while they were on their way. Returns the
    /// ones to fetch again, because a bootstrap has overtaken this answer.
    func takeDetails(_ reply: DetailReply) -> [DetailRef] {
        guard store.lean else { fetching = [:]; return [] }
        var stale: [DetailRef] = []
        let now = Date().timeIntervalSinceReferenceDate
        var changed = false, shown = false
        store.transaction {
            for item in reply.details {
                let key = item.ref.key
                guard let fetch = fetching[key] else { continue }
                guard reply.seq >= fetch.since else { stale.append(item.ref); continue }
                fetching[key] = nil
                let late = fetch.ops.filter { $0.seq > reply.seq }
                let entity = String(key.prefix { $0 != "/" })
                // Gone from the index since: deleted, or no longer mine to see.
                guard let root = item.rows[entity]?.first, let field = Self.textField(entity),
                      let known = store.row(entity: entity, id: item.ref.id) else { continue }
                store.beginDetail(key, seq: reply.seq, used: now)
                cached[key] = .init(used: now, bytes: 0, seq: reply.seq)
                failures[key] = nil
                // The root row itself, when the details are ahead of the op stream.
                let slim = Self.withoutText(root.filter { !$0.value.isNull }, field)
                if slim != Self.withoutText(known, field) {
                    store.put(entity: entity, id: item.ref.id, row: slim)
                    show(entity, item.ref.id, slim)
                    changed = true
                }
                for (e, rows) in item.rows where e != entity {
                    for row in rows { if let id = row["id"]?.string { store.putDetailRow(key, entity: e, id: id, row: row) } }
                }
                keepText(key, entity, item.ref.id, root, field)
                for op in late { take(op); changed = true }
                // In memory already (fetched again after a bootstrap), or wanted there now.
                if cached[key] != nil, resident[key] != nil || holders[key] != nil { admit(item.ref); shown = true } else if changed { overlay(key) }
            }
        }
        for ref in reply.missing {
            fetching[ref.key] = nil
            failures[ref.key] = "This is no longer available to you."
            shown = shown || holders[ref.key] != nil
        }
        for ref in reply.later { fetching[ref.key] = nil }
        trimCache()
        trimResident()
        if changed { bumpRevision() }
        if shown { detailRevision &+= 1 }
        return stale
    }

    /// Notes that these are being fetched: ops that touch them are kept until the answer is here.
    func beginFetch(_ refs: [DetailRef]) { for ref in refs where fetching[ref.key] == nil { fetching[ref.key] = Fetch(since: lastSeq) } }

    /// Held details that are not in memory.
    func awaited() -> [DetailRef] { store.lean ? holders.keys.filter { resident[$0] == nil }.compactMap(DetailRef.init(key:)) : [] }

    /// Everything something on screen holds.
    func held() -> [DetailRef] { holders.keys.compactMap(DetailRef.init(key:)) }

    /// What is likely to be opened next: unread inbox items, what was viewed last, favorites.
    func likelyNext() -> [DetailRef] {
        let inbox = notifications.values.filter { $0.deletedAt == nil && $0.readAt == nil }.sorted { $0.createdAt > $1.createdAt }.prefix(40)
            .compactMap { n in n.issueId.map(DetailRef.issue) ?? n.documentId.map(DetailRef.document) }
        let recent = recents.issueIds.map(DetailRef.issue)
        let starred = favorites.values.compactMap { DetailRef(entity: $0.kind == .issue ? Issue.entity : $0.kind == .document ? Document.entity : "", id: $0.targetId) }
        var seen = Set<DetailRef>()
        return (inbox + recent + starred).filter { ref in
            guard seen.insert(ref).inserted else { return false }
            switch ref { case .issue(let id): return issues[id] != nil; case .document(let id): return documents[id] != nil }
        }
    }

    /// Notes why details could not be fetched; the next `summon` tries again.
    func detailsFailed(_ refs: [DetailRef], _ reason: String) {
        for ref in refs { fetching[ref.key] = nil; if holders[ref.key] != nil { failures[ref.key] = reason } }
        detailRevision &+= 1
    }

    // MARK: Memory and disk

    /// Reads a detail from disk into memory, with unsent edits on top.
    private func admit(_ ref: DetailRef) {
        let key = ref.key, entity = String(key.prefix { $0 != "/" })
        resident[key] = Date().timeIntervalSinceReferenceDate
        // In entity order: comments come before the reactions on them.
        for part in store.detailRows(key) where part.entity != entity { show(part.entity, part.id, part.row) }
        if let row = store.row(entity: entity, id: ref.id) { show(entity, ref.id, row) }
        overlay(key)
    }

    /// Lays unsent edits to this issue or page, and to what hangs off it, back on top.
    private func overlay(_ key: String) {
        for m in store.outbox() where owner(of: m) == key { applyLocally(m, persist: false) }
    }

    private func owner(of m: Mutation) -> String? {
        if let ref = DetailRef(entity: m.entity, id: m.id) { return ref.key }
        guard Self.heavy.contains(m.entity) else { return nil }
        let row = (current(m.entity, m.id) ?? [:]).merging(m.data) { $1 }
        if case .detail(let key) = place(m.entity, m.id, row) { return key }
        return nil
    }

    func hasUnsentEdits(_ key: String) -> Bool { store.outbox().contains { owner(of: $0) == key } }

    /// Leaves the least recently used details in memory only up to `residentLimit`.
    func trimResident() {
        guard resident.count > Self.residentLimit else { return }
        let free = resident.filter { holders[$0.key] == nil }.sorted { $0.value < $1.value }
        for (key, _) in free.prefix(resident.count - Self.residentLimit) where !hasUnsentEdits(key) { evict(key) }
    }

    /// Takes a detail out of memory. It stays on disk.
    func evict(_ key: String) {
        guard resident.removeValue(forKey: key) != nil, let ref = DetailRef(key: key) else { return }
        for part in store.detailRows(key) where DetailRef(entity: part.entity, id: part.id) == nil { hide(part.entity, part.id) }
        if let row = current(ref.entity, ref.id) { show(ref.entity, ref.id, row) }
        detailRevision &+= 1
    }

    /// Forgets a detail entirely.
    private func drop(_ key: String) {
        if resident[key] != nil { evict(key) }
        cached[key] = nil
        store.dropDetail(key)
    }

    /// Makes room on disk: least recently used first, never what is open or has unsent edits.
    func trimCache(limit: Int = Workspace.detailLimit) {
        var total = cached.values.reduce(0) { $0 + $1.bytes }
        guard total > limit else { return }
        for (key, detail) in cached.sorted(by: { $0.value.used < $1.value.used }) where total > limit / 10 * 9 {
            guard resident[key] == nil, holders[key] == nil, fetching[key] == nil, !hasUnsentEdits(key) else { continue }
            total -= detail.bytes
            drop(key)
        }
    }
}

extension DetailRef {
    var entity: String { switch self { case .issue: Issue.entity; case .document: Document.entity } }
}
