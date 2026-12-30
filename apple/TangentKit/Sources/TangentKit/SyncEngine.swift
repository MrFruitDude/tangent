import Foundation
import CryptoKit
import Observation

public struct ServerConfig: Codable, Equatable, Sendable {
    public var url: URL
    public var token: String

    public init(url: URL, token: String) {
        self.url = url
        self.token = token
    }
}

/// Talks to a Tangent server: bootstrap, live WebSocket ops, and the outbox flush.
@MainActor
@Observable
public final class SyncEngine {
    nonisolated static let invalidTokenMessage = "The server didn't accept this token."

    public enum Status: Equatable, Sendable {
        case offline, connecting, live
        case failed(String)
    }

    public private(set) var status: Status = .offline
    /// Goes up when the board of agents may look different (server/src/agent_board.rs), also after
    /// a connection was lost: something may have been missed.
    public private(set) var agentsRevision = 0
    public let workspace: Workspace
    public private(set) var config: ServerConfig?

    @ObservationIgnored private let session: URLSession
    @ObservationIgnored private var socket: URLSessionWebSocketTask?
    @ObservationIgnored private var runTask: Task<Void, Never>?
    @ObservationIgnored private var flushing = false
    @ObservationIgnored private var flushAgain = false
    @ObservationIgnored private let clientId: String
    /// A refused edit left the rows here out of step and the refetch failed: fetch on reconnect.
    @ObservationIgnored private var mustBootstrap = false
    @ObservationIgnored private var bootstrapping: (id: UUID, config: ServerConfig?, task: Task<Void, Error>)?
    /// Which fields this server's rows have, as a fingerprint (nil: an older server).
    @ObservationIgnored private var rowFields: String?
    /// Details to fetch ahead of need, latest first, and text being searched (`SyncEngine+Details.swift`).
    @ObservationIgnored var ahead: [DetailRef] = []
    @ObservationIgnored var aheadTask: Task<Void, Never>?
    @ObservationIgnored var urgent: [DetailRef] = []
    @ObservationIgnored var askedText: TextQuery?
    @ObservationIgnored var textTask: Task<Void, Never>?

    /// Keeps no copies of answers on disk and no cookies: the cache here is the only one.
    public static let plainSession: URLSession = {
        let c = URLSessionConfiguration.ephemeral
        c.urlCache = nil
        c.httpCookieStorage = nil
        return URLSession(configuration: c)
    }()

    public init(workspace: Workspace, session: URLSession = .shared) {
        self.workspace = workspace
        self.session = session
        if let id = workspace.store.meta("client_id") {
            clientId = id
        } else {
            clientId = "c-" + UUID().uuidString.lowercased()
            workspace.store.setMeta("client_id", clientId)
        }
        workspace.onLocalMutation = { [weak self] in self?.flush() }
        workspace.onNeedDetail = { [weak self] in self?.need($0) }
        workspace.onNeedText = { [weak self] in self?.needText($0) }
    }

    // MARK: Connection

    public func connect(_ config: ServerConfig) {
        // A new server or a new token (possibly another person on the same server) starts
        // over: the rows here are someone else's. Unsent edits are set aside, not deleted: they
        // show and send again once the server says this is the person who made them (`loadMe`).
        let account = Self.account(config)
        let changedServer = self.config.map { $0 != config } ?? (workspace.store.meta("account") != account)
        self.config = config
        if changedServer {
            workspace.store.setOwner(Self.unknownOwner + account)
            workspace.store.setMeta("last_seq", "0")
            workspace.store.setMeta("account", account)
            workspace.store.setMeta("me_id", "")
            workspace.meId = nil
            workspace.resetSeqCache()
            // Recent searches and recently viewed issues belong to the old account too.
            workspace.recents.clear()
        }
        runTask?.cancel()
        runTask = Task { [weak self] in await self?.runLoop(forceBootstrap: changedServer) }
    }

    /// Who edits belong to between signing in and the server's answer.
    private static let unknownOwner = "?"

    /// Which server and token the replica belongs to; the token only as a hash.
    static func account(_ config: ServerConfig) -> String {
        config.url.absoluteString + "#" + SHA256.hash(data: Data(config.token.utf8)).prefix(8).map { String(format: "%02x", $0) }.joined()
    }

    public func disconnect() {
        runTask?.cancel()
        // Forgotten too: a reconnect must not wait for a cancelled one.
        bootstrapping?.task.cancel()
        bootstrapping = nil
        workspace.duringBootstrap = nil
        aheadTask?.cancel()
        textTask?.cancel()
        askedText = nil
        ahead = []
        socket?.cancel(with: .goingAway, reason: nil)
        status = .offline
    }

    private func runLoop(forceBootstrap: Bool) async {
        let upgrade = workspace.store.meta("archive_index") == nil && workspace.issues.values.contains { $0.archivedAt != nil }
        var needsBootstrap = forceBootstrap || workspace.isEmpty || upgrade
        var backoff: UInt64 = 1
        while !Task.isCancelled {
            status = .connecting
            do {
                try await loadMe()
                // A full copy from before, and a server that can now keep it: let go of it.
                if !needsBootstrap, !workspace.isLean { needsBootstrap = try await serverIsLean() }
                // An updated server gave its rows new fields, which the rows here lack.
                let current = rowFields == nil || rowFields == workspace.store.meta("row_fields")
                if !current { needsBootstrap = true }
                if workspace.rowsAreCurrent != current { workspace.rowsAreCurrent = current }
                if needsBootstrap || mustBootstrap {
                    try await bootstrap()
                    needsBootstrap = false
                    mustBootstrap = false
                }
                flush()
                try await listen()
                backoff = 1
            } catch is CancellationError {
                return
            } catch let error as SyncError where error == .unauthorized {
                status = .failed(Self.invalidTokenMessage)
                return
            } catch {
                // A socket torn down by `disconnect` is not a failure to report.
                if Task.isCancelled { return }
                status = .failed(error.localizedDescription)
            }
            if Task.isCancelled { return }
            try? await Task.sleep(nanoseconds: backoff * 1_000_000_000)
            backoff = min(backoff * 2, 30)
        }
    }

    func request(_ path: String, method: String = "GET", body: Data? = nil) -> URLRequest? {
        guard let config, let url = URL(string: path, relativeTo: config.url) else { return nil }
        var req = URLRequest(url: url)
        req.httpMethod = method
        req.setValue("Bearer \(config.token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = body
        req.timeoutInterval = 30
        return req
    }

    enum SyncError: Error, Equatable, LocalizedError {
        case unauthorized, badResponse(Int), rejected(String)
        var errorDescription: String? {
            switch self {
            case .unauthorized: "Unauthorized"
            case .badResponse(let code): "Server returned \(code)"
            case .rejected(let message): message
            }
        }
    }

    func send(_ req: URLRequest) async throws -> Data { try await sendForResponse(req).0 }

    private func sendForResponse(_ req: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let (data, response) = try await session.data(for: req)
        guard let http = response as? HTTPURLResponse else { throw SyncError.badResponse(0) }
        let code = http.statusCode
        if code == 401 { throw SyncError.unauthorized }
        if code == 422 {
            struct E: Decodable { struct Inner: Decodable { var message: String }; var error: Inner }
            throw SyncError.rejected((try? JSONDecoder().decode(E.self, from: data))?.error.message ?? "Rejected")
        }
        guard (200..<300).contains(code) else { throw SyncError.badResponse(code) }
        return (data, http)
    }

    /// The answer and its status, for calls that explain a refusal in the body (401 still
    /// throws `unauthorized`).
    func sendForAnswer(_ req: URLRequest) async throws -> (data: Data, status: Int) {
        let (data, response) = try await session.data(for: req)
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        if code == 401 { throw SyncError.unauthorized }
        return (data, code)
    }

    private func loadMe() async throws {
        guard let req = request("/api/me") else { return }
        let (data, response) = try await sendForResponse(req)
        rowFields = response.value(forHTTPHeaderField: "x-tangent-rows")
        let row = try JSONCoding.decoder.decode(Row.self, from: data)
        if let id = row["id"]?.string {
            workspace.meId = id
            workspace.store.setMeta("me_id", id)
            let owner = LocalStore.owner(server: config?.url.absoluteString ?? "", user: id), before = workspace.store.owner
            if before != owner { workspace.store.setOwner(owner, adopting: before.isEmpty || before.hasPrefix(Self.unknownOwner) ? before : nil) }
        }
    }

    /// Fetches every row again. Asked for twice at once (a refused edit during a reconnect), both
    /// wait for the same one: a second one would forget the ops the first is keeping, and whichever
    /// answer came last could be the older.
    public func bootstrap() async throws {
        if let running = bootstrapping, running.config == config { return try await running.task.value }
        bootstrapping?.task.cancel()
        let id = UUID()
        let task = Task { [weak self] () throws -> Void in
            defer { if self?.bootstrapping?.id == id { self?.bootstrapping = nil; self?.workspace.duringBootstrap = nil } }
            try await self?.fetchEverything()
        }
        bootstrapping = (id, config, task)
        workspace.duringBootstrap = []
        try await task.value
    }

    private func fetchEverything() async throws {
        guard var req = request("/api/bootstrap?archive_index=true&lean=true") else { return }
        req.timeoutInterval = 120
        let account = config
        let data = try await send(req)
        guard let head = FastJSON.bootstrapHead(data) else { throw SyncError.badResponse(200) }
        // What is open stays open: its text and comments arrive together with the new rows.
        var open: [DetailReply] = []
        if head.lean {
            var refs = workspace.held()
            workspace.beginFetch(refs)
            do {
                while !refs.isEmpty {
                    let reply = try await details(Array(refs.prefix(64)))
                    open.append(reply)
                    refs = reply.later + refs.dropFirst(64)
                }
            } catch {
                workspace.detailsFailed(workspace.held(), "Can’t reach the server. This opens once you’re back online.")
                throw error
            }
        }
        guard config == account, !Task.isCancelled else { throw CancellationError() }
        workspace.store.setMeta("archive_index", "1")
        workspace.store.setMeta("row_fields", rowFields)
        workspace.rowsAreCurrent = true
        workspace.replaceAll(lean: head.lean, seq: head.seq, details: open) { put in FastJSON.bootstrapRows(data, put) }
        for ref in workspace.awaited() { need(ref) }
    }

    private func listen() async throws {
        guard let config else { return }
        var comps = URLComponents(url: config.url.appendingPathComponent("api/sync"), resolvingAgainstBaseURL: false)!
        comps.scheme = config.url.scheme == "https" ? "wss" : "ws"
        comps.queryItems = [URLQueryItem(name: "archive_index", value: "true"), URLQueryItem(name: "agents", value: "true"), URLQueryItem(name: "since", value: String(workspace.lastSeq)), URLQueryItem(name: "token", value: config.token)]
        let task = session.webSocketTask(with: comps.url!)
        socket = task
        task.resume()
        defer { task.cancel(with: .goingAway, reason: nil) }

        let pinger = Task { [weak task] in
            while !Task.isCancelled {
                // Keeps proxies from closing a quiet socket; the system may move it to a
                // moment the machine is awake anyway.
                try? await Task.sleep(for: .seconds(40), tolerance: .seconds(10))
                task?.sendPing { _ in }
            }
        }
        defer { pinger.cancel() }

        while !Task.isCancelled {
            let message = try await task.receive()
            let data: Data
            switch message {
            case .string(let s): data = Data(s.utf8)
            case .data(let d): data = d
            @unknown default: continue
            }
            guard let frame = FastJSON.parse(data)?.object else { continue }
            if frame["type"]?.string == "ready" {
                status = .live
                agentsRevision += 1
                flush()
                for ref in workspace.awaited() { need(ref) }
                prefetch(workspace.likelyNext())
            } else if frame["type"]?.string == "agents" {
                agentsRevision += 1
            } else if let ops = frame["ops"]?.array {
                workspace.apply(ops: ops.compactMap(Op.init(json:)))
            }
        }
    }

    // MARK: Files

    /// Upload a file (`POST /api/files`). Embed the result with `file.markdown`, or list it on
    /// an issue with `Workspace.addFile`. Needs a connection; files are not queued offline.
    public func upload(_ data: Data, filename: String, contentType: String) async throws -> UploadedFile {
        guard var req = request("/api/files", method: "POST", body: data) else { throw SyncError.badResponse(0) }
        req.setValue(contentType, forHTTPHeaderField: "Content-Type")
        req.setValue(Self.headerFilename(filename), forHTTPHeaderField: "X-Filename")
        req.timeoutInterval = 300
        return try JSONCoding.decoder.decode(UploadedFile.self, from: try await send(req))
    }

    /// Percent-encode a filename so it fits in an ASCII header (`résumé.pdf` -> `r%C3%A9sum%C3%A9.pdf`).
    nonisolated static func headerFilename(_ name: String) -> String {
        let allowed = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._")
        return name.addingPercentEncoding(withAllowedCharacters: allowed) ?? "file"
    }

    /// An authorized request for a file URL from Markdown or an attachment (`/api/files/<id>`,
    /// resolved against the server). `nil` for URLs on other hosts, which need no token.
    public func fileRequest(_ url: String) -> URLRequest? {
        guard let config, let path = Self.serverFilePath(url, base: config.url.absoluteString) else { return nil }
        guard var req = request(path) else { return nil }
        req.setValue(nil, forHTTPHeaderField: "Content-Type")
        return req
    }

    /// The server path of a file the session's token may fetch: a relative upload
    /// (`/api/files/…`) or embed snapshot (`/api/embeds/images/…`), or any address on this
    /// server; nil otherwise, so the token never goes elsewhere.
    public nonisolated static func serverFilePath(_ url: String, base: String) -> String? {
        if url.hasPrefix("/") {
            // An image in a pull request, read with my GitHub sign-in (`GitHubMedia.source`).
            let media = url.hasPrefix("/api/github/pr/") && url.contains("/media?url=")
            return url.hasPrefix("/api/files/") || url.hasPrefix("/api/embeds/images/") || media ? url : nil
        }
        guard url.hasPrefix(base) else { return nil }
        let rest = String(url.dropFirst(base.count))
        return rest.hasPrefix("/") ? rest : "/" + rest
    }

    // MARK: Inbound tokens

    public func inboundTokens() async throws -> [InboundToken] {
        guard let req = request("/api/inbound-tokens") else { throw SyncError.badResponse(0) }
        struct List: Decodable { var tokens: [InboundToken] }
        return try JSONDecoder().decode(List.self, from: try await send(req)).tokens
    }

    /// Creates an inbound address for a team. The result carries the token and URL, shown once.
    /// `presets` makes it a per-template address; `emailAlias` picks its email local part.
    public func createInboundToken(team: String, label: String, presets: InboundPresets? = nil, emailAlias: String? = nil) async throws -> InboundToken {
        var object: [String: Any] = ["team": team, "label": label]
        if let presets, !presets.isEmpty, let data = try? JSONEncoder().encode(presets), let t = try? JSONSerialization.jsonObject(with: data) {
            object["template"] = t
        }
        if let emailAlias, !emailAlias.isEmpty { object["email_alias"] = emailAlias }
        let body = try JSONSerialization.data(withJSONObject: object)
        guard let req = request("/api/inbound-tokens", method: "POST", body: body) else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(InboundToken.self, from: try await send(req))
    }

    public func revokeInboundToken(_ id: String) async throws {
        guard let req = request("/api/inbound-tokens/\(id)", method: "DELETE") else { throw SyncError.badResponse(0) }
        _ = try await send(req)
    }

    /// The server this client talks to, for showing endpoints (MCP, webhooks) in settings.
    public var serverURL: URL? { config?.url }

    // MARK: Outbox

    /// Send queued mutations. Safe to call often; runs one flush at a time.
    public func flush() {
        guard config != nil else { return }
        if flushing { flushAgain = true; return }
        flushing = true
        Task { [weak self] in
            await self?.flushNow()
        }
    }

    private func flushNow() async {
        defer {
            flushing = false
            if flushAgain { flushAgain = false; flush() }
        }
        while true {
            let batch = Self.nextBatch(workspace.store.outbox(), limit: 200)
            if batch.isEmpty { return }
            do {
                try await post(batch)
                workspace.store.removeFromOutbox(Set(batch.map(\.mutation_id)))
            } catch SyncError.rejected {
                let r = await Self.redeliver(batch) { try await self.post($0) }
                if let message = r.errors.last { workspace.lastError = message }
                workspace.store.removeFromOutbox(Set(r.settled))
                if r.offline { return }
                do { try await bootstrap() } catch { mustBootstrap = true }
            } catch {
                return // offline: keep the outbox, retry on reconnect
            }
        }
    }

    /// What a second try of a rejected batch settled: sent or dropped (by mutation id), the
    /// server's reasons, and whether the connection dropped (the rest stays in the outbox).
    struct Redelivery { var settled: [String] = []; var errors: [String] = []; var offline = false }

    /// The most mutations one written batch may hold: the server's limit per request.
    nonisolated static let maxBatch = 500

    /// The next request's mutations: up to `limit` from the front of the outbox, without cutting
    /// a batch in two (a batch at the front is taken whole, even past `limit`).
    nonisolated static func nextBatch(_ outbox: [Mutation], limit: Int) -> [Mutation] {
        guard outbox.count > limit else { return outbox }
        var end = limit
        if let b = outbox[end - 1].batch, outbox[end].batch == b {
            let start = outbox[..<end].lastIndex { $0.batch != b }.map { $0 + 1 } ?? 0
            if start > 0 {
                end = start
            } else {
                while end < outbox.count, outbox[end].batch == b { end += 1 }
            }
        }
        return Array(outbox[..<end])
    }

    /// Consecutive mutations of one batch together; others alone.
    nonisolated static func groups(_ mutations: [Mutation]) -> [[Mutation]] {
        var out: [[Mutation]] = []
        for m in mutations {
            if let b = m.batch, out.last?.last?.batch == b {
                out[out.count - 1].append(m)
            } else {
                out.append([m])
            }
        }
        return out
    }

    /// One bad mutation rejects the whole request. Retry batch by batch (a lone mutation is its
    /// own), drop what the server refuses, whole: the server applies a request in one transaction,
    /// so a refused batch leaves nothing behind (PROP-10). The caller then resyncs so the replica
    /// matches the server again, which undoes the refused batch's optimistic writes.
    static func redeliver(_ batch: [Mutation], post: ([Mutation]) async throws -> Void) async -> Redelivery {
        var r = Redelivery()
        for group in groups(batch) {
            do {
                try await post(group)
            } catch SyncError.rejected(let message) {
                r.errors.append(message)
            } catch {
                r.offline = true
                return r
            }
            r.settled += group.map(\.mutation_id)
        }
        return r
    }

    private func post(_ mutations: [Mutation]) async throws {
        struct Body: Encodable { var client_id: String; var mutations: [Mutation] }
        // The batch id is the outbox's bookkeeping, not the server's.
        let wire = mutations.map { var m = $0; m.batch = nil; return m }
        guard let req = request("/api/mutate?archive_index=true", method: "POST", body: JSONCoding.encode(Body(client_id: clientId, mutations: wire))) else { return }
        guard let ops = FastJSON.parse(try await send(req))?.object?["ops"]?.array?.compactMap(Op.init(json:)) else { throw SyncError.badResponse(200) }
        // Acknowledged: drop these from the outbox before applying so overlays don't reapply them.
        workspace.store.removeFromOutbox(Set(mutations.map(\.mutation_id)))
        workspace.apply(ops: ops, advance: false, acknowledged: Set(mutations.map { $0.entity + "/" + $0.id }))
    }
}

extension SyncEngine {
    private struct ArchiveBatch: Decodable {
        let issues: [Row]
        let next: String?
    }

    private func readArchive(_ args: Row) async throws -> ArchiveBatch {
        guard let account = config, let req = request("/api/archive/issues", method: "POST", body: JSONCoding.encode(args)) else {
            throw SyncError.badResponse(0)
        }
        let data = try await send(req)
        try Task.checkCancellation()
        guard config == account else { throw CancellationError() }
        return try JSONDecoder().decode(ArchiveBatch.self, from: data)
    }

    public func loadArchivedIssues(_ ids: [String], reader: UUID) async throws {
        let missing = workspace.retainArchive(ids, reader: reader)
        for start in stride(from: 0, to: missing.count, by: 64) {
            try Task.checkCancellation()
            let batch = missing[start...].prefix(64)
            let result = try await readArchive(["ids": .array(batch.map(JSON.string))])
            workspace.showArchive(result.issues, reader: reader)
            if batch.contains(where: { workspace.issues[$0]?.isArchiveReference == true }) {
                throw SyncError.rejected("An archived issue is no longer available. Try again after syncing.")
            }
        }
    }

    // The server narrows the body candidates. Swift still performs final word, stem
    // and phrase matching across titles, descriptions, comments and labels.
    static func archivePrefixes(_ text: String) -> [String] {
        let query = SearchQuery(text)
        var words = query.terms.map { word in
            var stem = Stemmer.stem(word)
            if stem.count > 1 && (stem.last == "i" || stem.last == "y") { stem.removeLast() }
            return stem
        }
        words += query.phrases.compactMap { $0.max { $0.count < $1.count } }
        return Set(words.map { String($0.unicodeScalars.prefix(16)) }.filter { !$0.isEmpty }).sorted()
    }

    public func searchArchive(_ text: String, reader: UUID) async throws {
        let prefixes = Self.archivePrefixes(text)
        // With lean sync every search asks the server, archived issues included.
        guard !workspace.isLean, !prefixes.isEmpty, workspace.issues.values.contains(where: { $0.archivedAt != nil && workspace.rawRow(Issue.entity, $0.id)?["archive_ref"]?.bool == true }) else { return }
        for start in stride(from: 0, to: prefixes.count, by: 64) {
            var args: Row = ["prefixes": .array(prefixes[start...].prefix(64).map(JSON.string))]
            while true {
                try Task.checkCancellation()
                let result = try await readArchive(args)
                workspace.showArchive(result.issues, reader: reader)
                guard let next = result.next, next != args["after"]?.string else { break }
                args["after"] = .string(next)
            }
        }
    }
}
