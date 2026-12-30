import Foundation
import Testing
@testable import TangentKit

/// Lean sync: the server has the text and comments, this device borrows them
/// (`Workspace+Details.swift`), and unsent edits outlive everything else here.
@Suite @MainActor
struct LeanSyncTests {
    static let at = "2026-12-01T00:00:00.000Z"

    static func issue(_ id: String, title: String = "Slow list", text: String? = nil, seq: Double = 1) -> Row {
        var row: Row = ["id": .string(id), "team_id": "t", "title": .string(title), "number": .number(seq), "state_id": "s", "sort_order": .number(seq), "created_at": .string(at), "updated_at": .string(at)]
        if let text { row["description"] = .string(text) } else { row["body_ref"] = true }
        return row
    }
    static func comment(_ id: String, on issue: String, _ body: String) -> Row {
        ["id": .string(id), "issue_id": .string(issue), "user_id": "u", "body": .string(body), "created_at": .string(at)]
    }
    static let page: Row = ["id": "d", "title": "Notes", "workspace": true, "revision": 3, "body_ref": true, "created_at": .string(at), "updated_at": .string(at)]

    func workspace(_ store: LocalStore? = nil, issues: [Row] = [issue("i"), issue("j", title: "Other", seq: 2)], seq: Int = 10) throws -> Workspace {
        let ws = Workspace(store: try store ?? LocalStore.inMemory())
        fill(ws, issues: issues, seq: seq)
        return ws
    }

    func fill(_ ws: Workspace, issues: [Row], seq: Int, details: [DetailReply] = []) {
        ws.replaceAll(lean: true, seq: seq, details: details) { put in
            put("teams", ["id": "t", "name": "Team", "key": "TST"])
            put("users", ["id": "u", "name": "Ada"])
            put("workflow_states", ["id": "s", "team_id": "t", "name": "Todo", "type": "unstarted"])
            for i in issues { put("issues", i) }
            put("documents", Self.page)
            put("projects", ["id": "p", "name": "Launch"])
            put("comments", ["id": "pc", "project_id": "p", "user_id": "u", "body": "On the project", "created_at": .string(Self.at)])
            put("reactions", ["id": "rp", "comment_id": "pc", "user_id": "u", "emoji": "👍"])
        }
    }

    func reply(_ id: String = "i", seq: Int, text: String = "Full text", comments: [Row] = [], reactions: [Row] = []) -> DetailReply {
        DetailReply(seq: seq, details: [.init(ref: .issue(id), rows: ["issues": [Self.issue(id, text: text)], "comments": comments, "reactions": reactions])])
    }

    func fetch(_ ws: Workspace, _ reply: DetailReply) {
        ws.beginFetch(reply.details.map(\.ref))
        #expect(ws.takeDetails(reply).isEmpty)
    }

    func op(_ seq: Int, _ entity: String, _ id: String, _ row: Row?) -> Op { Op(seq: seq, entity: entity, id: id, kind: row == nil ? "delete" : "upsert", data: row) }

    @Test func textIsNeverMistakenForEmptyAndLoadsOnDemand() throws {
        let ws = try workspace(), view = UUID()
        var asked: [DetailRef] = []
        ws.onNeedDetail = { asked.append($0) }
        #expect(ws.issues["i"]?.isTextMissing == true && ws.issues["i"]?.description == "")
        #expect(ws.documents["d"]?.isTextMissing == true)
        #expect(ws.detailState(.issue("i")) == .loading)
        // Comments on projects, and what hangs off them, are always here.
        #expect(ws.comments.keys.sorted() == ["pc"] && ws.reactions.keys.sorted() == ["rp"])
        #expect(!ws.hold(.issue("i"), by: view))
        #expect(asked == [.issue("i")])
        fetch(ws, reply(seq: 10, comments: [Self.comment("c", on: "i", "Same here")], reactions: [["id": "r", "comment_id": "c", "user_id": "u", "emoji": "👍"]]))
        #expect(ws.detailState(.issue("i")) == .ready)
        #expect(ws.issues["i"]?.description == "Full text" && ws.issues["i"]?.isTextMissing == false)
        #expect(ws.topLevelComments("i").map(\.id) == ["c"] && ws.reactions["r"] != nil)
        // Opened again after a restart: from this disk, without asking.
        let again = Workspace(store: ws.store)
        again.onNeedDetail = { _ in Issue.record("asked the server for what is on this disk") }
        #expect(again.issues["i"]?.isTextMissing == true && again.comments["c"] == nil)
        #expect(again.comment("c")?.body == "Same here")
        #expect(again.hold(.issue("i"), by: view))
        #expect(again.issues["i"]?.description == "Full text" && again.comments["c"]?.body == "Same here" && again.reactions["r"] != nil)
    }

    @Test func prefetchedDetailsStayOutOfMemoryAndOpsKeepThemCurrent() throws {
        let ws = try workspace(), view = UUID()
        let before = ws.revision
        fetch(ws, reply(seq: 10, comments: [Self.comment("c", on: "i", "Old")]))
        #expect(ws.isAtHand(.issue("i")) && !ws.hasDetail(.issue("i")))
        #expect(ws.comments["c"] == nil && ws.revision == before)
        ws.apply(ops: [op(11, "comments", "c", Self.comment("c", on: "i", "New")), op(12, "comments", "c2", Self.comment("c2", on: "i", "More")),
                       op(13, "reactions", "r", ["id": "r", "comment_id": "c2", "user_id": "u", "emoji": "👍"]),
                       op(14, "issues", "i", Self.issue("i", title: "Renamed", text: "Edited")), op(15, "comments", "x", Self.comment("x", on: "j", "Not fetched"))])
        #expect(ws.issues["i"]?.title == "Renamed" && ws.issues["i"]?.isTextMissing == true)
        #expect(ws.comments["c2"] == nil && ws.store.row(entity: "comments", id: "x") == nil)
        #expect(ws.hold(.issue("i"), by: view))
        #expect(ws.issues["i"]?.description == "Edited" && ws.comments["c"]?.body == "New" && ws.reactions["r"] != nil)
        ws.apply(ops: [op(16, "thread_subscriptions", "ts", ["id": "ts", "comment_id": "c2", "user_id": "u", "created_at": .string(Self.at)])])
        #expect(ws.threadSubscriptions["ts"] != nil)
        ws.apply(ops: [op(17, "comments", "c", nil), op(18, "comments", "c3", Self.comment("c3", on: "i", "Live"))])
        #expect(ws.topLevelComments("i").map(\.id).sorted() == ["c2", "c3"])
        ws.apply(ops: [op(19, "issues", "i", nil)])
        #expect(ws.issues["i"] == nil && ws.comments["c2"] == nil && !ws.isAtHand(.issue("i")))
        #expect(ws.store.detailRows("issues/i").isEmpty)
    }

    /// The answer is read at one moment and arrives at another; neither order may lose a change.
    @Test func opsThatRaceAFetchAreNeitherLostNorUndone() throws {
        let ws = try workspace(), view = UUID()
        ws.hold(.issue("i"), by: view)
        ws.beginFetch([.issue("i")])
        // Read at 11, but 12 to 14 reached this device first.
        ws.apply(ops: [op(11, "comments", "a", Self.comment("a", on: "i", "in the answer")), op(12, "comments", "b", Self.comment("b", on: "i", "after it")),
                       op(13, "reactions", "r", ["id": "r", "comment_id": "a", "user_id": "u", "emoji": "👍"]), op(14, "issues", "i", Self.issue("i", text: "Newest"))])
        _ = ws.takeDetails(reply(seq: 11, text: "Older", comments: [Self.comment("a", on: "i", "in the answer")]))
        #expect(ws.issues["i"]?.description == "Newest")
        #expect(ws.topLevelComments("i").map(\.id).sorted() == ["a", "b"] && ws.reactions["r"] != nil)

        // Read at 20, ahead of the stream: what the stream still has to say about it is old news.
        fetch(ws, reply("j", seq: 20, text: "Final", comments: [Self.comment("k", on: "j", "final")]))
        ws.apply(ops: [op(15, "issues", "j", Self.issue("j", text: "Draft")), op(16, "comments", "k", Self.comment("k", on: "j", "typo")),
                       op(17, "comments", "gone", Self.comment("gone", on: "j", "deleted again")), op(18, "comments", "gone", nil)])
        ws.hold(.issue("j"), by: view)
        #expect(ws.issues["j"]?.description == "Final")
        #expect(ws.topLevelComments("j").map(\.body) == ["final"])
        #expect(ws.lastSeq == 18)
    }

    @Test func aBootstrapKeepsWhatIsOpenAndRefusesOlderAnswers() throws {
        let ws = try workspace(), view = UUID()
        ws.hold(.issue("i"), by: view)
        ws.beginFetch([.issue("i"), .issue("j")])
        let old = reply("j", seq: 12)
        fill(ws, issues: [Self.issue("i"), Self.issue("j", seq: 2)], seq: 30, details: [reply(seq: 31, text: "Still open")])
        #expect(ws.issues["i"]?.description == "Still open" && ws.hasDetail(.issue("i")))
        #expect(ws.takeDetails(old) == [.issue("j")])
        #expect(!ws.isAtHand(.issue("j")))
        // Ops that arrived during the bootstrap are not lost, wherever it was read.
        ws.duringBootstrap = []
        ws.apply(ops: [op(41, "issues", "n", Self.issue("n", title: "New")), op(42, "issues", "m", Self.issue("m", title: "Newer"))])
        fill(ws, issues: [Self.issue("i"), Self.issue("n", title: "New")], seq: 41)
        #expect(ws.issues["m"]?.title == "Newer" && ws.lastSeq == 42)
    }

    @Test func unsentEditsSurviveEvictionRestartAndALostCache() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("lean-\(UUID())")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let path = dir.appendingPathComponent("replica.db").path, view = UUID()
        do {
            let ws = try workspace(try LocalStore(path: path))
            ws.hold(.issue("i"), by: view)
            fetch(ws, reply(seq: 10))
            ws.updateIssues(["i"], ["description": "Mine"])
            ws.addComment(issueId: "i", body: "Unsent")
            ws.createIssue(teamId: "t", title: "Made here", description: "All of it")
            ws.release(.issue("i"), by: view)
            // Never pushed out while the server hasn't got it.
            for n in 0..<30 { ws.beginFetch([.document("d")]); ws.hold(n % 2 == 0 ? .issue("j") : .document("d"), by: view) }
            ws.trimCache(limit: 0)
            #expect(ws.issues["i"]?.description == "Mine")
        }
        do {
            let ws = Workspace(store: try LocalStore(path: path))
            #expect(ws.pendingCount == 3)
            #expect(ws.hold(.issue("i"), by: view))
            #expect(ws.issues["i"]?.description == "Mine" && ws.topLevelComments("i").map(\.body) == ["Unsent"])
            #expect(ws.issues.values.first { $0.title == "Made here" }?.description == "All of it")
        }
        // Someone deletes the cache.
        for tail in ["", "-wal", "-shm"] { try? FileManager.default.removeItem(atPath: path + tail) }
        let ws = Workspace(store: try LocalStore(path: path))
        #expect(ws.isEmpty && ws.pendingCount == 3 && ws.lastSeq == 0)
        fill(ws, issues: [Self.issue("i")], seq: 12)
        #expect(ws.issues.values.contains { $0.title == "Made here" && $0.description == "All of it" })
        #expect(ws.issues["i"]?.isTextMissing == true)
        ws.hold(.issue("i"), by: view)
        fetch(ws, reply(seq: 12, text: "Theirs"))
        #expect(ws.issues["i"]?.description == "Mine" && ws.topLevelComments("i").map(\.body) == ["Unsent"])
    }

    @Test func theCacheStaysUnderItsLimitOldestFirst() throws {
        let ws = try workspace(issues: (0..<20).map { Self.issue("n\($0)", seq: Double($0)) }), view = UUID()
        for n in 0..<20 { fetch(ws, reply("n\(n)", seq: 10, text: String(repeating: "x", count: 1000))) }
        ws.hold(.issue("n0"), by: view)
        ws.trimCache(limit: 10_000)
        #expect(ws.cached.values.reduce(0) { $0 + $1.bytes } <= 10_000)
        #expect(ws.isAtHand(.issue("n0")) && ws.isAtHand(.issue("n19")) && !ws.isAtHand(.issue("n1")))
        #expect(ws.issues.count == 20)
        // In memory only the open one and the last few.
        for n in 11..<20 { ws.summon(.issue("n\(n)")) }
        #expect(ws.resident.count <= Workspace.residentLimit && ws.hasDetail(.issue("n0")))
    }

    @Test func aFullReplicaIsLeftBehindWithItsOutboxKept() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("lean-\(UUID())")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let path = dir.appendingPathComponent("replica.db").path
        // As the last release left it: rows, meta and outbox in one file.
        do {
            let old = try LocalStore(path: path)
            let m = Mutation(entity: "issues", id: "i", kind: "update", data: ["title": "Unsent"])
            try old.exec("""
                CREATE TABLE outbox (seq INTEGER PRIMARY KEY AUTOINCREMENT, json TEXT NOT NULL);
                INSERT INTO outbox (json) VALUES ('\(JSONCoding.encodeString(m))');
                INSERT INTO main.meta VALUES ('account', 'http://server#abc'), ('me_id', 'u'), ('last_seq', '7'), ('client_id', 'c-1'), ('composer_autodraft', 'draft');
                INSERT INTO records VALUES ('teams', 't', '{"id":"t","name":"Team","key":"TST"}'), ('issues', 'i', '{"id":"i","team_id":"t","title":"Old","state_id":"s","description":"Full"}');
                DELETE FROM durable.kept;
                """)
        }
        for _ in 0..<2 {  // Opening twice changes nothing.
            let ws = Workspace(store: try LocalStore(path: path))
            #expect(!ws.isLean && ws.lastSeq == 7 && ws.pendingCount == 1)
            #expect(ws.issues["i"]?.title == "Unsent" && ws.issues["i"]?.description == "Full" && ws.hasDetail(.issue("i")))
            #expect(ws.store.owner == "http://server#u" && ws.store.meta("client_id") == "c-1" && ws.store.meta("composer_autodraft") == "draft")
        }
        let ws = Workspace(store: try LocalStore(path: path))
        fill(ws, issues: [Self.issue("i")], seq: 9)
        #expect(ws.isLean && ws.issues["i"]?.title == "Unsent" && ws.pendingCount == 1 && ws.lastSeq == 9)
        // An older app reads these: no rows and nothing seen, so it syncs from the start.
        #expect(ws.store.count("SELECT COUNT(*) FROM records") == 0 && ws.store.count("SELECT value FROM main.meta WHERE key = 'last_seq'") == 0)
        // An older server again: everything is here, as before.
        ws.replaceAll(entities: ["teams": [["id": "t", "name": "Team", "key": "TST"]], "issues": [Self.issue("i", text: "Full")]], seq: 3)
        #expect(!ws.isLean && ws.hasDetail(.issue("i")) && ws.issues["i"]?.description == "Full" && ws.issues["i"]?.title == "Unsent")
    }

    @Test func anotherPersonsUnsentEditsWaitForThem() throws {
        let ws = try workspace()
        ws.store.setOwner("http://server#ada")
        ws.updateIssues(["i"], ["title": "Ada's"])
        ws.store.setOwner("http://server#bo")
        #expect(ws.pendingCount == 0 && ws.store.outbox().isEmpty)
        ws.store.clearOutbox()
        ws.store.setOwner("?new")
        ws.updateIssues(["j"], ["title": "Before the server said who"])
        ws.store.setOwner("http://server#ada", adopting: "?new")
        #expect(ws.store.outbox().compactMap { $0.data["title"]?.string } == ["Ada's", "Before the server said who"])
    }

    @Test func aDamagedCacheIsSetAsideAndEditsKept() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("lean-\(UUID())")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let path = dir.appendingPathComponent("replica.db").path
        do { try LocalStore(path: path).enqueue(Mutation(entity: "issues", id: "i", kind: "delete")) }
        for tail in ["-wal", "-shm"] { try? FileManager.default.removeItem(atPath: path + tail) }
        try Data(repeating: 7, count: 8192).write(to: URL(fileURLWithPath: path))
        let store = try LocalStore(path: path)
        #expect(store.outboxCount() == 1 && FileManager.default.fileExists(atPath: path + ".damaged"))
    }

    @Test func searchAsksTheServerForTextAndMergesTheAnswer() throws {
        let ws = try workspace()
        var asked: [TextQuery] = []
        ws.onNeedText = { asked.append($0) }
        #expect(ws.searchIssues("slow").hits.map(\.issue.id) == ["i"])
        #expect(ws.searchIssues("other crash").hits.isEmpty)
        #expect(asked.last?.terms == ["other", "crash"])
        ws.takeMatches(TextMatches(issues: ["j": .init(terms: [1], source: .comment, text: "It crashes on wake")]), for: asked.last!)
        #expect(ws.searchIssues("other crash").hits.map(\.issue.id) == ["j"])
        let q = TextQuery(SearchQuery("wake"))
        ws.takeMatches(TextMatches(issues: ["j": .init(terms: [0], source: .comment, text: "It crashes on wake")], documents: ["d": .init(terms: [0])]), for: q)
        let hit = ws.searchIssues("wake").hits.first
        #expect(hit?.tier == .content && hit?.snippet?.source == .comment && hit?.snippet?.text.contains("wake") == true)
        #expect(ws.searchDocuments("wake").map(\.id) == ["d"])
        ws.takeMatches(TextMatches(issues: ["i": .init()], documents: ["d": .init()]), for: TextQuery(containing: Workspace.documentLink("d")))
        #expect(ws.references(toDocument: "d") == [.issue("i")])
    }

    @Test func copiesWaitForTheText() throws {
        let ws = try workspace(), view = UUID()
        #expect(ws.duplicateIssue("i", includeChildren: false) == nil && ws.pendingCount == 0)
        #expect(ws.makeRecurring("i", every: 1, unit: .week) == nil)
        fetch(ws, reply(seq: 10))
        ws.hold(.issue("i"), by: view)
        let copy = try #require(ws.duplicateIssue("i", includeChildren: false))
        #expect(ws.issues[copy]?.description == "Full text")
    }

    /// A row from before the server had these fields: not known is not empty.
    @Test func aFieldTheRowsLackIsNotKnownRatherThanEmpty() throws {
        let ws = try workspace()
        ws.replaceAll(lean: true, seq: 11) { put in
            put("users", ["id": "u", "name": "Ada"])
            put("initiatives", ["id": "old", "name": "Old", "created_at": .string(Self.at)])
            put("initiatives", ["id": "new", "name": "New", "created_at": .string(Self.at), "summary": "", "agent_ids": [], "agent_instructions": "", "member_ids": []])
        }
        #expect(!ws.rowsAreCurrent)
        #expect(ws.initiatives["old"]?.summary == nil && ws.agentInstructions(.initiative("old")) == nil && !ws.hasAgentMembers(.initiative("old")))
        #expect(ws.initiatives["new"]?.summary == "" && ws.agentInstructions(.initiative("new")) == "" && ws.hasAgentMembers(.initiative("new")))
        // The list isn't known, so adding to it must not replace it.
        ws.toggleMember(.initiative("old"), person: "u")
        #expect(ws.pendingCount == 0)
        ws.toggleMember(.initiative("new"), person: "u")
        #expect(ws.pendingCount == 1 && ws.initiatives["new"]?.memberIds == ["u"])
    }

    @Test func anAlertCanQuoteACommentThatIsNotKept() throws {
        let ws = try workspace()
        ws.meId = "me"
        var alert = ""
        ws.onNewNotifications = { alert = ws.alertText($0[0]).body }
        ws.apply(ops: [op(11, "comments", "c", Self.comment("c", on: "i", "Look at this")),
                       op(12, "notifications", "n", ["id": "n", "user_id": "me", "actor_id": "u", "kind": "comment", "issue_id": "i", "comment_id": "c", "created_at": .string(Self.at)])])
        #expect(alert.contains("Look at this") && ws.comments["c"] == nil)
    }

    @Test func rowsSurviveTheReaderAndWriter() throws {
        let row: Row = ["s": "quote \" slash \\ tab \t line \n é 👩‍🚀 \u{1}", "n": 12, "f": -1.5e-7, "big": 1_798_000_000_123, "t": true, "none": nil,
                        "a": [1, nil, "x"], "o": ["merged": nil, "k": []], "empty": ""]
        var kept = row
        kept["none"] = nil
        #expect(FastJSON.parseRow(Data(FastJSON.encode(row).utf8)) == kept)
        #expect(FastJSON.parse(Data(#" {"u":"\u00e9\ud83d\ude00\/","x":[ ] , "e":{ }} "#.utf8))?.object == ["u": "é😀/", "x": [], "e": [:]])
        for bad in ["", "{", "[1,]", "{\"a\":1}x", "tru", "fals", "nul", "nullx", "1 2", "\"open", "{a:1}", "[1 2]", "-"] {
            if let read = FastJSON.parse(Data(bad.utf8)) { Issue.record("read \(bad) as \(read)") }
        }
        let boot = Data(#"{"entities":{"teams":[{"id":"t","seq":4}],"x":[]},"lean":true,"seq":9}"#.utf8)
        #expect(FastJSON.bootstrapHead(boot)?.seq == 9 && FastJSON.bootstrapHead(boot)?.lean == true)
        var rows: [String] = []
        FastJSON.bootstrapRows(boot) { rows.append($0 + ($1["id"]?.string ?? "")) }
        #expect(rows == ["teamst"])
    }
}

/// Two lean clients against a real server, editing, fetching and forgetting at random, then
/// compared with what the server has:
/// `tangent-server --db lean.db --demo --addr 127.0.0.1:7994`, then
/// `TANGENT_LEAN_SERVER=http://127.0.0.1:7994 swift test --filter leanClientsAgree`
@MainActor
@Test(.enabled(if: ProcessInfo.processInfo.environment["TANGENT_LEAN_SERVER"] != nil))
func leanClientsAgreeWithTheServer() async throws {
    let env = ProcessInfo.processInfo.environment
    let config = ServerConfig(url: URL(string: env["TANGENT_LEAN_SERVER"]!)!, token: env["TANGENT_TEST_TOKEN"] ?? "tangent_dev_token")
    func client() async throws -> (Workspace, SyncEngine) {
        let ws = Workspace(store: try LocalStore.inMemory()), sync = SyncEngine(workspace: ws, session: SyncEngine.plainSession)
        sync.connect(config)
        try await until("live") { sync.status == .live }
        return (ws, sync)
    }
    func until(_ what: String, _ done: () -> Bool) async throws {
        for _ in 0..<4000 { if done() { return }; try await Task.sleep(nanoseconds: 5_000_000) }
        Issue.record("timed out waiting: \(what)")
        throw CancellationError()
    }
    let (a, syncA) = try await client(), (b, syncB) = try await client()
    #expect(a.isLean && b.isLean && a.issues.values.allSatisfy(\.isTextMissing))
    // A server whose rows gained fields since: everything is fetched once more, then not again.
    let fields = try #require(a.store.meta("row_fields"))
    a.store.setMeta("row_fields", "before the update")
    syncA.disconnect()
    let revision = a.archiveRevision
    syncA.connect(config)
    try await until("live again") { syncA.status == .live }
    #expect(a.store.meta("row_fields") == fields && a.archiveRevision > revision && a.rowsAreCurrent)
    let ids = Array(a.issues.values.filter { $0.archivedAt == nil }.map(\.id).sorted().prefix(6)), view = UUID()
    var random = SystemRandomNumberGenerator()
    for round in 0..<160 {
        let ws = Bool.random(using: &random) ? a : b, sync = ws === a ? syncA : syncB
        let id = ids.randomElement(using: &random)!, ref = DetailRef.issue(id)
        switch Int.random(in: 0..<9, using: &random) {
        case 0: ws.hold(ref, by: view)
        case 1: ws.release(ref, by: view)
        case 2: ws.addComment(issueId: id, body: "comment \(round)")
        case 3: if ws.hasDetail(ref) { ws.updateIssues([id], ["description": .string("text \(round)")]) }
        case 4: if let c = ws.topLevelComments(id).randomElement(using: &random) { ws.toggleReaction("👍", on: .comment(c.id)) }
        case 5: if let c = ws.comments(for: id).filter({ ws.canDelete($0) }).randomElement(using: &random) { ws.deleteComment(c.id) }
        case 6: ws.setPriority([id], Priority.allCases.randomElement(using: &random)!)
        case 7: sync.prefetch(ids.map(DetailRef.issue))
        default: if round % 2 == 0 {
                // Twice at once, as when an edit is refused during a refetch.
                async let first: Void = sync.bootstrap(), second: Void = sync.bootstrap()
                _ = try await (first, second)
            } else { ws.trimCache(limit: 0) }
        }
        if round % 3 == 0 { try await Task.sleep(nanoseconds: UInt64.random(in: 0..<20_000_000, using: &random)) }
    }
    try await until("sent") { a.pendingCount == 0 && b.pendingCount == 0 }
    // Ops arrive in order, so with this one everything before it is here. (The server's newest
    // `seq` won't do: it can be someone else's notification, which never reaches these clients.)
    let marker = "done-\(UUID().uuidString)"
    a.submit([Mutation(entity: "labels", id: marker, kind: "create", data: ["name": .string(marker), "color": "#888888"])])
    try await until("marker") { a.pendingCount == 0 && a.store.row(entity: "labels", id: marker) != nil && b.labels[marker] != nil && a.lastSeq >= b.lastSeq }
    let (truth, syncT) = try await client()
    for id in ids {
        for ws in [a, b, truth] { ws.hold(.issue(id), by: view) }
        try await until("loaded") { [a, b, truth].allSatisfy { $0.hasDetail(.issue(id)) } }
        func state(_ ws: Workspace) -> [String] {
            [ws.issues[id]!.description, "\(ws.issues[id]!.priority)"] + ws.comments(for: id).map { "\($0.id) \($0.body)" }.sorted()
                + ws.reactions.values.filter { r in ws.comments(for: id).contains { r.target == .comment($0.id) } }.map { "\($0.id) \($0.emoji)" }.sorted()
        }
        #expect(state(a) == state(truth) && state(b) == state(truth), "\(id)")
    }
    // Text search is the server's.
    b.addComment(issueId: ids[0], body: "a zanzibar comment")
    try await until("sent") { b.pendingCount == 0 }
    _ = a.searchIssues("zanzibar")
    try await until("found") { !a.searchIssues("zanzibar").hits.isEmpty }
    #expect(a.searchIssues("zanzibar").hits.map(\.issue.id) == [ids[0]])
    for s in [syncA, syncB, syncT] { s.disconnect() }
}
