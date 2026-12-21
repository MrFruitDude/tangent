import Foundation
import SQLite3

/// The on-device replica: raw rows, sync metadata and the outbox, in one SQLite file.
public final class LocalStore {
    private var db: OpaquePointer?
    private var statements: [String: OpaquePointer] = [:]
    private static let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

    public init(path: String) throws {
        guard sqlite3_open_v2(path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX, nil) == SQLITE_OK else {
            throw StoreError.open(String(cString: sqlite3_errmsg(db)))
        }
        try exec("""
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS records (entity TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (entity, id)) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS outbox (seq INTEGER PRIMARY KEY AUTOINCREMENT, json TEXT NOT NULL);
            """)
    }

    public static func inMemory() throws -> LocalStore { try LocalStore(path: ":memory:") }

    deinit {
        for s in statements.values { sqlite3_finalize(s) }
        sqlite3_close(db)
    }

    public enum StoreError: Error { case open(String), sql(String) }

    public func exec(_ sql: String) throws {
        var err: UnsafeMutablePointer<CChar>?
        if sqlite3_exec(db, sql, nil, nil, &err) != SQLITE_OK {
            let message = err.map { String(cString: $0) } ?? "unknown"
            sqlite3_free(err)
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

    private func run(_ sql: String, _ values: [String] = []) {
        let s = prepared(sql)
        bind(s, values)
        sqlite3_step(s)
    }

    private func column(_ s: OpaquePointer?, _ i: Int32) -> String {
        sqlite3_column_text(s, i).map { String(cString: $0) } ?? ""
    }

    public func transaction(_ body: () -> Void) {
        run("BEGIN")
        body()
        run("COMMIT")
    }

    // MARK: records

    public func put(entity: String, id: String, row: Row) {
        run("INSERT OR REPLACE INTO records (entity, id, json) VALUES (?1, ?2, ?3)", [entity, id, JSONCoding.encodeString(row)])
    }

    public func delete(entity: String, id: String) {
        run("DELETE FROM records WHERE entity = ?1 AND id = ?2", [entity, id])
    }

    public func clearRecords() { run("DELETE FROM records") }

    /// One stored row (the server's version: local edits live in the outbox).
    public func row(entity: String, id: String) -> Row? {
        let s = prepared("SELECT json FROM records WHERE entity = ?1 AND id = ?2")
        bind(s, [entity, id])
        defer { sqlite3_reset(s) }
        guard sqlite3_step(s) == SQLITE_ROW, let ptr = sqlite3_column_blob(s, 0) else { return nil }
        return FastJSON.parseRow(Data(bytes: ptr, count: Int(sqlite3_column_bytes(s, 0))))
    }

    /// All rows, grouped by entity.
    public func loadAll() -> [String: [Row]] {
        var out: [String: [Row]] = [:]
        let s = prepared("SELECT entity, json FROM records")
        sqlite3_exec(db, "BEGIN", nil, nil, nil)
        defer { sqlite3_exec(db, "COMMIT", nil, nil, nil) }
        while sqlite3_step(s) == SQLITE_ROW {
            let entity = column(s, 0)
            guard let ptr = sqlite3_column_blob(s, 1) else { continue }
            let data = Data(bytesNoCopy: UnsafeMutableRawPointer(mutating: ptr), count: Int(sqlite3_column_bytes(s, 1)), deallocator: .none)
            if let row = FastJSON.parseRow(data) {
                out[entity, default: []].append(row)
            }
        }
        return out
    }

    // MARK: meta

    public func meta(_ key: String) -> String? {
        let s = prepared("SELECT value FROM meta WHERE key = ?1")
        bind(s, [key])
        return sqlite3_step(s) == SQLITE_ROW ? column(s, 0) : nil
    }

    public func setMeta(_ key: String, _ value: String?) {
        if let value { run("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", [key, value]) }
        else { run("DELETE FROM meta WHERE key = ?1", [key]) }
    }

    // MARK: outbox

    public func enqueue(_ m: Mutation) {
        run("INSERT INTO outbox (json) VALUES (?1)", [JSONCoding.encodeString(m)])
    }

    public func outbox() -> [Mutation] {
        var out: [Mutation] = []
        let s = prepared("SELECT json FROM outbox ORDER BY seq")
        while sqlite3_step(s) == SQLITE_ROW {
            if let m = try? JSONCoding.decoder.decode(Mutation.self, from: Data(column(s, 0).utf8)) { out.append(m) }
        }
        return out
    }

    public func removeFromOutbox(_ ids: Set<String>) {
        let all = outboxRows()
        transaction {
            for (seq, m) in all where ids.contains(m.mutation_id) {
                run("DELETE FROM outbox WHERE seq = ?1", [String(seq)])
            }
        }
    }

    private func outboxRows() -> [(Int, Mutation)] {
        var out: [(Int, Mutation)] = []
        let s = prepared("SELECT seq, json FROM outbox ORDER BY seq")
        while sqlite3_step(s) == SQLITE_ROW {
            let seq = Int(sqlite3_column_int64(s, 0))
            if let m = try? JSONCoding.decoder.decode(Mutation.self, from: Data(column(s, 1).utf8)) { out.append((seq, m)) }
        }
        return out
    }

    public func clearOutbox() { run("DELETE FROM outbox") }

    public func outboxCount() -> Int {
        let s = prepared("SELECT COUNT(*) FROM outbox")
        return sqlite3_step(s) == SQLITE_ROW ? Int(sqlite3_column_int64(s, 0)) : 0
    }
}
