import Foundation
import SQLite3

/// What this device keeps on disk, in two files:
///
/// - **The cache** (`path`): server rows. The server is the only full copy, so this file can be
///   deleted at any time; the next launch fetches it again.
/// - **The durable file** (`path.outbox`): edits the server has not accepted yet, whose they
///   are, and the few things only this device knows (the composer's draft, recents).
///
/// The cache is `lean` (rows for lists and counts, plus the text and comments of recently used
/// issues and pages, `Workspace+Details.swift`) or, against a server that can't do that, a full
/// copy in the `records` table, exactly as before. An older app opening a lean file finds
/// `records` empty and syncs again.
public final class LocalStore {
    private var db: OpaquePointer?
    private var statements: [String: OpaquePointer] = [:]
    private static let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

    public init(path: String) throws {
        do {
            try open(path)
        } catch StoreError.damaged {
            // Nothing in a damaged cache is lost for good: set it aside and fetch it again.
            for s in statements.values { sqlite3_finalize(s) }
            statements = [:]
            sqlite3_close(db)
            db = nil
            Self.setAside(path)
            try open(path)
        }
        lean = meta("lean") == "1"
        owner = meta("owner") ?? ""
    }

    public static func inMemory() throws -> LocalStore { try LocalStore(path: ":memory:") }

    deinit {
        for s in statements.values { sqlite3_finalize(s) }
        sqlite3_close(db)
    }

    public enum StoreError: Error { case open(String), sql(String), damaged }

    private func open(_ path: String) throws {
        guard sqlite3_open_v2(path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX, nil) == SQLITE_OK else {
            throw StoreError.open(String(cString: sqlite3_errmsg(db)))
        }
        try exec("""
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA cache_size = -1024;
            PRAGMA journal_size_limit = 1048576;
            CREATE TABLE IF NOT EXISTS records (entity TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (entity, id)) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS cache (entity TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (entity, id)) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS details (owner TEXT PRIMARY KEY, used REAL NOT NULL, bytes INTEGER NOT NULL, seq INTEGER NOT NULL) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS detail_rows (owner TEXT NOT NULL, entity TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (owner, entity, id)) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS detail_rows_row ON detail_rows (entity, id);
            """)
        let durable = path == ":memory:" ? path : path + ".outbox"
        do {
            try attach(durable)
        } catch StoreError.damaged {
            // Unreadable edits stay on disk beside the new file, never deleted.
            try? exec("DETACH DATABASE durable")
            Self.setAside(durable)
            try attach(durable)
        }
        try adoptLegacyOutbox()
    }

    private func attach(_ path: String) throws {
        // Full sync: an edit survives a power cut once it is shown. The cache doesn't need that.
        try exec("""
            ATTACH DATABASE '\(path.replacingOccurrences(of: "'", with: "''"))' AS durable;
            PRAGMA durable.journal_mode = WAL;
            PRAGMA durable.synchronous = FULL;
            PRAGMA durable.cache_size = -64;
            CREATE TABLE IF NOT EXISTS durable.unsent (seq INTEGER PRIMARY KEY AUTOINCREMENT, owner TEXT NOT NULL, mutation_id TEXT NOT NULL UNIQUE, json TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS durable.kept (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            """)
    }

    private static func setAside(_ path: String) {
        let files = FileManager.default
        try? files.removeItem(atPath: path + ".damaged")
        try? files.moveItem(atPath: path, toPath: path + ".damaged")
        for tail in ["-wal", "-shm"] { try? files.removeItem(atPath: path + tail) }
    }

    /// Before the durable file existed, unsent edits lived in the replica. They are copied and
    /// committed there before they are removed here, so a crash in between can only repeat the
    /// copy, which `mutation_id` makes harmless.
    private func adoptLegacyOutbox() throws {
        let s = prepared("SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = 'outbox'")
        let exists = sqlite3_step(s) == SQLITE_ROW
        sqlite3_reset(s)
        guard exists else { return }
        let account = value("SELECT value FROM main.meta WHERE key = 'account'") ?? ""
        let me = value("SELECT value FROM main.meta WHERE key = 'me_id'") ?? ""
        let owner = me.isEmpty ? "" : Self.owner(server: String(account.prefix { $0 != "#" }), user: me)
        let keys = Self.durableKeys.map { "'\($0)'" }.sorted().joined(separator: ",")
        try exec("""
            BEGIN;
            INSERT OR IGNORE INTO durable.unsent (owner, mutation_id, json)
                SELECT '\(owner.replacingOccurrences(of: "'", with: "''"))', json_extract(json, '$.mutation_id'), json FROM main.outbox ORDER BY seq;
            INSERT OR IGNORE INTO durable.kept (key, value) SELECT key, value FROM main.meta WHERE key IN (\(keys));
            INSERT OR IGNORE INTO durable.kept (key, value) VALUES ('owner', '\(owner.replacingOccurrences(of: "'", with: "''"))');
            COMMIT;
            DROP TABLE main.outbox;
            """)
    }

    /// Whose edits these are: a person on a server. A new sign-in by the same person keeps them.
    static func owner(server: String, user: String) -> String { server + "#" + user }

    public func exec(_ sql: String) throws {
        var err: UnsafeMutablePointer<CChar>?
        let code = sqlite3_exec(db, sql, nil, nil, &err)
        if code != SQLITE_OK {
            let message = err.map { String(cString: $0) } ?? "unknown"
            sqlite3_free(err)
            if sqlite3_get_autocommit(db) == 0 { sqlite3_exec(db, "ROLLBACK", nil, nil, nil) }
            if code & 0xff == SQLITE_NOTADB || code & 0xff == SQLITE_CORRUPT { throw StoreError.damaged }
            throw StoreError.sql(message)
        }
    }

    private func prepared(_ sql: String) -> OpaquePointer? {
        if let s = statements[sql] {
            sqlite3_reset(s)
            sqlite3_clear_bindings(s)
            return s
        }
        var s: OpaquePointer?
        guard sqlite3_prepare_v2(db, sql, -1, &s, nil) == SQLITE_OK else { return nil }
        statements[sql] = s
        return s
    }

    private func bind(_ s: OpaquePointer?, _ values: [String]) {
        for (i, v) in values.enumerated() { sqlite3_bind_text(s, Int32(i + 1), v, -1, Self.transient) }
    }

    @discardableResult
    private func run(_ sql: String, _ values: [String] = []) -> Bool {
        let s = prepared(sql)
        bind(s, values)
        defer { sqlite3_reset(s) }
        return sqlite3_step(s) == SQLITE_DONE
    }

    private func value(_ sql: String, _ values: [String] = []) -> String? {
        let s = prepared(sql)
        bind(s, values)
        defer { sqlite3_reset(s) }
        return sqlite3_step(s) == SQLITE_ROW ? column(s, 0) : nil
    }

    /// One number, for tests that look at the file itself.
    func count(_ sql: String) -> Int { Int(value(sql) ?? "") ?? -1 }

    private func column(_ s: OpaquePointer?, _ i: Int32) -> String {
        sqlite3_column_text(s, i).map { String(cString: $0) } ?? ""
    }

    private func json(_ s: OpaquePointer?, _ i: Int32) -> Row? {
        guard let ptr = sqlite3_column_blob(s, i) else { return nil }
        return FastJSON.parseRow(UnsafeRawBufferPointer(start: ptr, count: Int(sqlite3_column_bytes(s, i))))
    }

    public func transaction(_ body: () -> Void) {
        run("BEGIN")
        body()
        run("COMMIT")
    }

    // MARK: Rows

    /// Whether the cache leaves out what `/api/details` can fetch.
    public private(set) var lean = false
    private var table: String { lean ? "cache" : "records" }

    /// Empties the cache before a new bootstrap fills it. Unsent edits are elsewhere.
    func startOver(lean: Bool) {
        self.lean = lean
        for t in ["records", "cache", "details", "detail_rows"] { run("DELETE FROM main.\(t)") }
        // An older app reads `last_seq`: with `records` empty, it must start from nothing.
        for key in ["last_seq", "cache_seq"] { run("INSERT OR REPLACE INTO main.meta (key, value) VALUES (?1, '0')", [key]) }
        setMeta("lean", lean ? "1" : nil)
    }

    /// Gives freed pages back to the disk after a large change (leaving the full copy behind).
    func shrink() {
        let pages = Int(value("PRAGMA main.page_count") ?? "") ?? 0, free = Int(value("PRAGMA main.freelist_count") ?? "") ?? 0
        if free > 256, free * 4 > pages { run("VACUUM main") }
        _ = value("PRAGMA main.wal_checkpoint(TRUNCATE)")
    }

    /// Lets go of SQLite's page cache (Tangent went to the background).
    func releaseMemory() { sqlite3_db_release_memory(db) }

    public func put(entity: String, id: String, row: Row) {
        run("INSERT OR REPLACE INTO main.\(table) (entity, id, json) VALUES (?1, ?2, ?3)", [entity, id, FastJSON.encode(row)])
    }

    public func delete(entity: String, id: String) {
        run("DELETE FROM main.\(table) WHERE entity = ?1 AND id = ?2", [entity, id])
    }

    /// One stored row (the server's version: local edits live in the outbox), with its text when
    /// that is on this device.
    public func row(entity: String, id: String) -> Row? {
        let s = prepared("SELECT json FROM main.\(table) WHERE entity = ?1 AND id = ?2")
        bind(s, [entity, id])
        var found = sqlite3_step(s) == SQLITE_ROW ? json(s, 0) : nil
        sqlite3_reset(s)
        guard lean, found == nil || found?["body_ref"] != nil else { return found }
        let d = prepared("SELECT json FROM main.detail_rows WHERE entity = ?1 AND id = ?2")
        bind(d, [entity, id])
        defer { sqlite3_reset(d) }
        guard sqlite3_step(d) == SQLITE_ROW, let part = json(d, 0) else { return found }
        guard found != nil else { return DetailRef(entity: entity, id: id) == nil ? part : nil }
        found!.merge(part) { $1 }
        found!["body_ref"] = nil
        return found
    }

    /// Every cached row, one at a time, so the whole copy is never in memory twice.
    func eachRow(_ body: (String, Row) -> Void) {
        let s = prepared("SELECT entity, json FROM main.\(table)")
        defer { sqlite3_reset(s) }
        var entity = "", raw: [UInt8] = []
        while sqlite3_step(s) == SQLITE_ROW {
            // Rows come grouped by entity: make its name once, not once per row.
            let name = UnsafeBufferPointer(start: sqlite3_column_text(s, 0), count: Int(sqlite3_column_bytes(s, 0)))
            if !name.elementsEqual(raw) { raw = Array(name); entity = String(decoding: raw, as: UTF8.self) }
            if let row = json(s, 1) { body(entity, row) }
        }
    }

    // MARK: Details (the text and comments of one issue or page, `Workspace+Details.swift`)

    struct Detail { var used: Double; var bytes: Int; var seq: Int }

    func details() -> [String: Detail] {
        var out: [String: Detail] = [:]
        let s = prepared("SELECT owner, used, bytes, seq FROM main.details")
        defer { sqlite3_reset(s) }
        while sqlite3_step(s) == SQLITE_ROW {
            out[column(s, 0)] = Detail(used: sqlite3_column_double(s, 1), bytes: Int(sqlite3_column_int64(s, 2)), seq: Int(sqlite3_column_int64(s, 3)))
        }
        return out
    }

    /// Records a detail (with no rows yet) as of `seq`, replacing what was there.
    func beginDetail(_ owner: String, seq: Int, used: Double) {
        dropDetail(owner)
        run("INSERT INTO main.details (owner, used, bytes, seq) VALUES (?1, ?2, 0, ?3)", [owner, String(used), String(seq)])
    }

    func touchDetail(_ owner: String, used: Double) { run("UPDATE main.details SET used = ?2 WHERE owner = ?1", [owner, String(used)]) }

    func dropDetail(_ owner: String) {
        run("DELETE FROM main.detail_rows WHERE owner = ?1", [owner])
        run("DELETE FROM main.details WHERE owner = ?1", [owner])
    }

    func putDetailRow(_ owner: String, entity: String, id: String, row: Row) {
        run("INSERT OR REPLACE INTO main.detail_rows (owner, entity, id, json) VALUES (?1, ?2, ?3, ?4)", [owner, entity, id, FastJSON.encode(row)])
    }

    func deleteDetailRow(entity: String, id: String) { run("DELETE FROM main.detail_rows WHERE entity = ?1 AND id = ?2", [entity, id]) }

    func detailRows(_ owner: String) -> [(entity: String, id: String, row: Row)] {
        var out: [(entity: String, id: String, row: Row)] = []
        let s = prepared("SELECT entity, id, json FROM main.detail_rows WHERE owner = ?1")
        bind(s, [owner])
        defer { sqlite3_reset(s) }
        while sqlite3_step(s) == SQLITE_ROW { if let row = json(s, 2) { out.append((column(s, 0), column(s, 1), row)) } }
        return out
    }

    func detailOwner(entity: String, id: String) -> String? {
        value("SELECT owner FROM main.detail_rows WHERE entity = ?1 AND id = ?2", [entity, id])
    }

    /// Measures a detail again after its rows changed.
    func weighDetail(_ owner: String) -> Int {
        run("UPDATE main.details SET bytes = (SELECT COALESCE(SUM(LENGTH(json)), 0) FROM main.detail_rows WHERE owner = ?1) WHERE owner = ?1", [owner])
        return Int(value("SELECT bytes FROM main.details WHERE owner = ?1", [owner]) ?? "") ?? 0
    }

    // MARK: Meta

    /// Kept in the durable file: losing them would lose something no server has.
    private static let durableKeys: Set<String> = ["account", "client_id", "owner", "composer_autodraft", "recent_searches", "recent_issues"]

    private func place(_ key: String) -> (table: String, key: String) {
        if Self.durableKeys.contains(key) { return ("durable.kept", key) }
        return ("main.meta", lean && key == "last_seq" ? "cache_seq" : key)
    }

    public func meta(_ key: String) -> String? {
        let at = place(key)
        return value("SELECT value FROM \(at.table) WHERE key = ?1", [at.key])
    }

    public func setMeta(_ key: String, _ value: String?) {
        let at = place(key)
        if let value { run("INSERT OR REPLACE INTO \(at.table) (key, value) VALUES (?1, ?2)", [at.key, value]) }
        else { run("DELETE FROM \(at.table) WHERE key = ?1", [at.key]) }
    }

    // MARK: Outbox

    /// The person whose edits are shown and sent. Anyone else's stay on disk, unsent and
    /// untouched, until they sign in here again.
    private(set) var owner = ""
    /// The owner's edits in order, so asking what is pending never reads the disk.
    private var pending: [Mutation]?

    /// Hands the outbox to `owner`. Edits written since sign-in, before the server said who this
    /// is (`temporary`), become theirs.
    func setOwner(_ owner: String, adopting temporary: String? = nil) {
        if let temporary, temporary != owner { run("UPDATE durable.unsent SET owner = ?1 WHERE owner = ?2", [owner, temporary]) }
        self.owner = owner
        setMeta("owner", owner)
        pending = nil
    }

    /// False when the disk refused it: the edit then lasts only until Tangent quits.
    @discardableResult
    public func enqueue(_ m: Mutation) -> Bool {
        _ = outbox()
        pending?.append(m)
        return run("INSERT OR REPLACE INTO durable.unsent (owner, mutation_id, json) VALUES (?1, ?2, ?3)", [owner, m.mutation_id, JSONCoding.encodeString(m)])
    }

    public func outbox() -> [Mutation] {
        if let pending { return pending }
        var out: [Mutation] = []
        let s = prepared("SELECT json FROM durable.unsent WHERE owner = ?1 ORDER BY seq")
        bind(s, [owner])
        defer { sqlite3_reset(s) }
        while sqlite3_step(s) == SQLITE_ROW {
            if let m = try? JSONCoding.decoder.decode(Mutation.self, from: Data(column(s, 0).utf8)) { out.append(m) }
        }
        pending = out
        return out
    }

    public func removeFromOutbox(_ ids: Set<String>) {
        guard outbox().contains(where: { ids.contains($0.mutation_id) }) else { return }
        transaction { for id in ids { run("DELETE FROM durable.unsent WHERE mutation_id = ?1", [id]) } }
        pending?.removeAll { ids.contains($0.mutation_id) }
    }

    public func clearOutbox() {
        run("DELETE FROM durable.unsent WHERE owner = ?1", [owner])
        pending = []
    }

    public func outboxCount() -> Int { outbox().count }
}
