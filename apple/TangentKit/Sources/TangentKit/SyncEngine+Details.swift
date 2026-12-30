import Foundation

// Lean sync over HTTP: fetching an issue's or page's text and comments when it is opened or
// likely to be, and asking the server to search them (`Workspace+Details.swift`).

extension SyncEngine {
    /// Whether this server can keep the heavy parts to itself. An empty request costs nothing; an
    /// older server doesn't know the address.
    func serverIsLean() async throws -> Bool {
        guard let req = request("/api/details", method: "POST", body: Data("{}".utf8)) else { return false }
        return (200..<300).contains(try await sendForAnswer(req).status)
    }

    /// Fetches details ahead of need, so opening one of `refs` doesn't wait: call it with the
    /// rows on screen, the row under the pointer or the keyboard. Cheap to call often. The
    /// latest call goes first; what is on this device already is skipped.
    public func prefetch(_ refs: [DetailRef]) {
        guard workspace.isLean, status == .live else { return }
        let fresh = refs.filter { !workspace.isAtHand($0) && workspace.fetching[$0.key] == nil && workspace.failures[$0.key] == nil }
        guard !fresh.isEmpty else { return }
        let set = Set(fresh)
        ahead = Array((fresh + ahead.filter { !set.contains($0) }).prefix(256))
        guard aheadTask == nil else { return }
        aheadTask = Task { [weak self] in
            // One batch at a time, after a moment for a scroll to settle.
            try? await Task.sleep(for: .milliseconds(60), tolerance: .milliseconds(20))
            while let self, !Task.isCancelled, self.status == .live {
                let batch = Array(self.ahead.prefix(32))
                guard !batch.isEmpty else { break }
                self.ahead.removeFirst(batch.count)
                await self.load(batch)
            }
            self?.aheadTask = nil
        }
    }

    /// Fetches one someone is waiting for, ahead of any `prefetch`. What is asked for in one turn
    /// (a page of cards appearing) goes in one request.
    func need(_ ref: DetailRef) {
        ahead.removeAll { $0 == ref }
        guard workspace.fetching[ref.key] == nil else { return }
        workspace.beginFetch([ref])
        urgent.append(ref)
        guard urgent.count == 1 else { return }
        Task {
            let refs = urgent
            urgent = []
            for start in stride(from: 0, to: refs.count, by: 64) { await load(Array(refs[start...].prefix(64))) }
        }
    }

    /// Fetches details and hands them to the workspace. Failures are noted there.
    func load(_ refs: [DetailRef]) async {
        let refs = refs.filter { !workspace.isAtHand($0) || workspace.fetching[$0.key] != nil }
        guard !refs.isEmpty else { return }
        workspace.beginFetch(refs)
        do {
            let reply = try await details(refs)
            let again = workspace.takeDetails(reply) + reply.later
            if !again.isEmpty { await load(again) }
        } catch SyncError.badResponse(let code) where code == 404 || code == 405 {
            // The server was replaced by an older one: go back to keeping everything.
            workspace.detailsFailed(refs, "Loading…")
            try? await bootstrap()
        } catch {
            workspace.detailsFailed(refs, "Can’t reach the server. This opens once you’re back online.")
        }
    }

    /// The issue or page a comment is on, with its details on this device. A link names only the
    /// comment. Nil when it is gone, hidden from me, or the server can't be reached.
    public func locate(comment id: String) async -> DetailRef? {
        if let c = workspace.comment(id) { return c.issueId.map(DetailRef.issue) ?? c.documentId.map(DetailRef.document) }
        guard workspace.isLean, let ref = try? await details([], comments: [id]).details.first?.ref else { return nil }
        await load([ref])
        return workspace.comment(id) == nil ? nil : ref
    }

    func details(_ refs: [DetailRef], comments: [String] = []) async throws -> DetailReply {
        var issues: [JSON] = [], documents: [JSON] = []
        for ref in refs { if case .issue(let id) = ref { issues.append(.string(id)) } else { documents.append(.string(ref.id)) } }
        let account = config
        guard let req = request("/api/details", method: "POST", body: Data(FastJSON.encode(["issues": .array(issues), "documents": .array(documents), "comments": .from(comments)]).utf8)) else { throw SyncError.badResponse(0) }
        let data = try await send(req)
        guard config == account else { throw CancellationError() }
        guard let reply = FastJSON.parse(data).flatMap(DetailReply.init(json:)) else { throw SyncError.badResponse(200) }
        return reply
    }

    /// Runs `body` with these details in memory, fetching what isn't on this device: for work
    /// that copies text, such as an export. Throws when some can't be read.
    @discardableResult
    public func withDetails<T>(_ refs: [DetailRef], _ body: () -> T) async throws -> T {
        let holder = UUID()
        defer { for ref in refs { workspace.release(ref, by: holder) } }
        // Held first, so making room for one never throws out another.
        for ref in refs { workspace.retain(ref, by: holder) }
        let missing = refs.filter { !workspace.isAtHand($0) }
        for start in stride(from: 0, to: missing.count, by: 64) {
            var batch = Array(missing[start...].prefix(64))
            while !batch.isEmpty {
                workspace.beginFetch(batch)
                do {
                    let reply = try await details(batch)
                    batch = workspace.takeDetails(reply) + reply.later
                } catch {
                    workspace.detailsFailed(batch, "Can’t reach the server.")
                    throw error
                }
            }
        }
        for ref in refs where !workspace.hasDetail(ref) && workspace.isAtHand(ref) { workspace.summon(ref) }
        return body()
    }

    /// `withDetails` for a button: at once when everything is on this device, else as soon as it
    /// is, and with a plain message when it can't be.
    public func whenReady(_ refs: [DetailRef], _ body: @escaping @MainActor () -> Void) {
        if refs.allSatisfy({ workspace.isAtHand($0) }) {
            let holder = UUID()
            for ref in refs { workspace.hold(ref, by: holder) }
            body()
            for ref in refs { workspace.release(ref, by: holder) }
            return
        }
        Task {
            do { try await withDetails(refs, body) }
            catch { workspace.lastError = "Can’t reach the server to read the full text. Try again once you’re back online." }
        }
    }

    // MARK: Text

    /// Asks the server for a search, once typing pauses. Only the latest search is asked for.
    func needText(_ query: TextQuery) {
        guard askedText != query else { return }
        askedText = query
        textTask?.cancel()
        textTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled, let self else { return }
            // No answer is an empty one for now: titles still match, and it is asked again later.
            let found = (try? await self.lookup(query)) ?? TextMatches()
            guard !Task.isCancelled else { return }
            self.askedText = nil
            self.workspace.takeMatches(found, for: query)
        }
    }

    func lookup(_ query: TextQuery) async throws -> TextMatches {
        var args: Row = [:]
        if let text = query.contains { args["contains"] = .string(text) }
        else {
            args["terms"] = .array(query.terms.prefix(32).map(JSON.string))
            args["phrases"] = .array(query.phrases.prefix(8).map { .array($0.prefix(4).map(JSON.string)) })
        }
        guard let req = request("/api/lookup", method: "POST", body: Data(FastJSON.encode(args).utf8)) else { throw SyncError.badResponse(0) }
        guard let reply = FastJSON.parse(try await send(req))?.object else { throw SyncError.badResponse(200) }
        func read(_ key: String) -> [String: TextMatches.Match] {
            var out: [String: TextMatches.Match] = [:]
            for hit in reply[key]?.array ?? [] {
                guard let hit = hit.object, let id = hit["id"]?.string else { continue }
                let snippet = hit["snippet"]?.object
                out[id] = .init(terms: Set(hit["terms"]?.array?.compactMap(\.int) ?? []), phrases: Set(hit["phrases"]?.array?.compactMap(\.int) ?? []),
                                source: snippet?["source"]?.string.flatMap(SearchHit.Snippet.Source.init(rawValue:)) ?? .description, text: snippet?["text"]?.string ?? "")
            }
            return out
        }
        return TextMatches(issues: read("issues"), documents: read("documents"))
    }
}

extension DetailReply {
    init?(json: JSON) {
        guard let o = json.object, let seq = o["seq"]?.int, let details = o["details"]?.array else { return nil }
        func ref(_ v: JSON) -> DetailRef? {
            guard let o = v.object, let entity = o["entity"]?.string, let id = o["id"]?.string else { return nil }
            return DetailRef(entity: entity, id: id)
        }
        self.seq = seq
        self.details = details.compactMap { d in
            guard let r = ref(d), let rows = d.object?["rows"]?.object else { return nil }
            return Item(ref: r, rows: rows.mapValues { $0.array?.compactMap(\.object) ?? [] })
        }
        missing = o["missing"]?.array?.compactMap(ref) ?? []
        later = o["later"]?.array?.compactMap(ref) ?? []
    }
}

extension FastJSON {
    /// A bootstrap's `seq`, and whether it is lean, without building its rows.
    static func bootstrapHead(_ data: Data) -> (seq: Int, lean: Bool)? {
        data.withUnsafeBytes { bytes in
            var r = JSONReader(bytes)
            var seq: Int?, lean = false
            let whole = r.members { r, key in
                switch key {
                case "seq": seq = r.value()?.int; return seq != nil
                case "lean": lean = r.value()?.bool ?? false; return true
                default: return r.skip()
                }
            }
            return whole ? seq.map { ($0, lean) } : nil
        }
    }

    /// A bootstrap's rows one by one, so the reply is never in memory a second time as a tree.
    static func bootstrapRows(_ data: Data, _ put: (String, Row) -> Void) {
        data.withUnsafeBytes { bytes in
            var r = JSONReader(bytes)
            _ = r.members { r, key in
                guard key == "entities" else { return r.skip() }
                return r.members { r, entity in
                    r.elements { r in
                        guard case .object(let row)? = r.value() else { return false }
                        put(entity, row)
                        return true
                    }
                }
            }
        }
    }
}

extension Op {
    init?(json: JSON) {
        guard let o = json.object, let seq = o["seq"]?.int, let entity = o["entity"]?.string, let id = o["id"]?.string, let kind = o["kind"]?.string else { return nil }
        self.init(seq: seq, entity: entity, id: id, kind: kind, data: o["data"]?.object, mutation_id: o["mutation_id"]?.string, client_id: o["client_id"]?.string)
    }
}
