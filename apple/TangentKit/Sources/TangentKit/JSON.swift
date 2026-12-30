import Foundation
import os

/// A JSON value. Rows travel through the sync protocol as `[String: JSON]` objects.
public enum JSON: Sendable, Hashable, Codable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSON])
    case object([String: JSON])

    public init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() { self = .null }
        else if let b = try? c.decode(Bool.self) { self = .bool(b) }
        else if let n = try? c.decode(Double.self) { self = .number(n) }
        else if let s = try? c.decode(String.self) { self = .string(s) }
        else if let a = try? c.decode([JSON].self) { self = .array(a) }
        else { self = .object(try c.decode([String: JSON].self)) }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .null: try c.encodeNil()
        case .bool(let b): try c.encode(b)
        case .number(let n):
            if n == n.rounded(), abs(n) < 1e15 { try c.encode(Int64(n)) } else { try c.encode(n) }
        case .string(let s): try c.encode(s)
        case .array(let a): try c.encode(a)
        case .object(let o): try c.encode(o)
        }
    }

    public var string: String? { if case .string(let s) = self { s } else { nil } }
    /// A boolean; the numbers 0 and 1 also count (SQLite stores booleans as integers).
    public var bool: Bool? {
        switch self {
        case .bool(let b): b
        case .number(let n): n != 0
        default: nil
        }
    }
    public var double: Double? { if case .number(let n) = self { n } else { nil } }
    public var int: Int? { double.map { Int($0) } }
    public var array: [JSON]? { if case .array(let a) = self { a } else { nil } }
    public var object: [String: JSON]? { if case .object(let o) = self { o } else { nil } }
    public var isNull: Bool { if case .null = self { true } else { false } }
}

extension JSON: ExpressibleByStringLiteral, ExpressibleByIntegerLiteral, ExpressibleByFloatLiteral, ExpressibleByNilLiteral, ExpressibleByBooleanLiteral, ExpressibleByArrayLiteral, ExpressibleByDictionaryLiteral {
    public init(stringLiteral value: String) { self = .string(value) }
    public init(integerLiteral value: Int) { self = .number(Double(value)) }
    public init(floatLiteral value: Double) { self = .number(value) }
    public init(nilLiteral: ()) { self = .null }
    public init(booleanLiteral value: Bool) { self = .bool(value) }
    public init(arrayLiteral elements: JSON...) { self = .array(elements) }
    public init(dictionaryLiteral elements: (String, JSON)...) { self = .object(Dictionary(elements, uniquingKeysWith: { $1 })) }
}

public extension JSON {
    static func from(_ s: String?) -> JSON { s.map(JSON.string) ?? .null }
    static func from(_ i: Int?) -> JSON { i.map { .number(Double($0)) } ?? .null }
    static func from(_ d: Date?) -> JSON { d.map { .string(Dates.fractional.string(from: $0)) } ?? .null }
    static func from(_ list: [String]) -> JSON { .array(list.map(JSON.string)) }
}

public typealias Row = [String: JSON]

enum JSONCoding {
    static let encoder: JSONEncoder = {
        let e = JSONEncoder()
        e.outputFormatting = [.sortedKeys]
        return e
    }()
    static let decoder = JSONDecoder()

    static func encode<T: Encodable>(_ value: T) -> Data { (try? encoder.encode(value)) ?? Data("null".utf8) }
    static func encodeString<T: Encodable>(_ value: T) -> String { String(decoding: encode(value), as: UTF8.self) }
}

/// Rows are read and written by the thousand (first sync, launch), so they have their own reader
/// and writer: one pass over the bytes, with nothing built in between.
public enum FastJSON {
    public static func parse(_ data: Data) -> JSON? {
        data.withUnsafeBytes { var r = JSONReader($0); return r.document() }
    }

    public static func parseRow(_ data: Data) -> Row? { data.withUnsafeBytes(parseRow) }

    static func parseRow(_ bytes: UnsafeRawBufferPointer) -> Row? { var r = JSONReader(bytes); return r.document()?.object }

    static func encode(_ row: Row) -> String {
        var out: [UInt8] = []
        out.reserveCapacity(row.count * 32)
        write(row, &out)
        return String(decoding: out, as: UTF8.self)
    }

    private static func write(_ row: Row, _ out: inout [UInt8]) {
        out.append(UInt8(ascii: "{"))
        var first = true
        for (k, v) in row {
            // A missing field reads as null, so nulls only cost space.
            if case .null = v { continue }
            if first { first = false } else { out.append(UInt8(ascii: ",")) }
            write(k, &out)
            out.append(UInt8(ascii: ":"))
            write(v, &out)
        }
        out.append(UInt8(ascii: "}"))
    }

    private static func write(_ v: JSON, _ out: inout [UInt8]) {
        switch v {
        case .null: out += "null".utf8
        case .bool(let b): out += (b ? "true" : "false").utf8
        case .number(let n):
            if n == n.rounded(), abs(n) < 1e15 { out += String(Int64(n)).utf8 } else if n.isFinite { out += String(n).utf8 } else { out += "null".utf8 }
        case .string(let s): write(s, &out)
        case .array(let a):
            out.append(UInt8(ascii: "["))
            for (i, v) in a.enumerated() { if i > 0 { out.append(UInt8(ascii: ",")) }; write(v, &out) }
            out.append(UInt8(ascii: "]"))
        case .object(let o):
            // Inside a value a null can mean something ("no status for this stage"): keep it.
            out.append(UInt8(ascii: "{"))
            for (i, (k, v)) in o.enumerated() { if i > 0 { out.append(UInt8(ascii: ",")) }; write(k, &out); out.append(UInt8(ascii: ":")); write(v, &out) }
            out.append(UInt8(ascii: "}"))
        }
    }

    private static func write(_ s: String, _ out: inout [UInt8]) {
        out.append(UInt8(ascii: "\""))
        for b in s.utf8 {
            switch b {
            case UInt8(ascii: "\""), UInt8(ascii: "\\"): out.append(UInt8(ascii: "\\")); out.append(b)
            case 0..<0x20: out += String(format: "\\u%04x", b).utf8
            default: out.append(b)
            }
        }
        out.append(UInt8(ascii: "\""))
    }
}

/// A strict JSON reader over bytes that stay valid while it runs.
struct JSONReader {
    private let bytes: UnsafeBufferPointer<UInt8>
    private(set) var at = 0

    init(_ raw: UnsafeRawBufferPointer) { bytes = raw.bindMemory(to: UInt8.self) }

    /// The whole input as one value; nil when it is anything else.
    mutating func document() -> JSON? {
        // Never `? v : nil` here: `nil` is also how a JSON null is written.
        guard let v = value(), peek() == nil else { return Optional.none }
        return v
    }

    /// The next byte that isn't white space, without taking it.
    private mutating func peek() -> UInt8? {
        while at < bytes.count {
            let b = bytes[at]
            if b == 32 || b == 10 || b == 13 || b == 9 { at += 1 } else { return b }
        }
        return nil
    }

    private mutating func take(_ b: UInt8) -> Bool {
        guard peek() == b else { return false }
        at += 1
        return true
    }

    private mutating func literal(_ word: StaticString) -> Bool {
        let n = word.utf8CodeUnitCount
        guard at + n <= bytes.count, memcmp(bytes.baseAddress! + at, word.utf8Start, n) == 0 else { return false }
        at += n
        return true
    }

    mutating func value() -> JSON? {
        switch peek() {
        case UInt8(ascii: "\""): return string().map(JSON.string)
        case UInt8(ascii: "{"):
            var o: [String: JSON] = [:]
            guard members({ r, key in
                guard let v = r.value() else { return false }
                o[key] = v
                return true
            }) else { return nil }
            return .object(o)
        case UInt8(ascii: "["):
            var a: [JSON] = []
            guard elements({ r in
                guard let v = r.value() else { return false }
                a.append(v)
                return true
            }) else { return nil }
            return .array(a)
        case UInt8(ascii: "t"): guard literal("true") else { return Optional.none }; return .bool(true)
        case UInt8(ascii: "f"): guard literal("false") else { return Optional.none }; return .bool(false)
        case UInt8(ascii: "n"): guard literal("null") else { return Optional.none }; return JSON.null
        default: return number().map(JSON.number)
        }
    }

    /// Reads an object, handing each key to `body`, which must read its value.
    mutating func members(_ body: (inout JSONReader, String) -> Bool) -> Bool {
        guard take(UInt8(ascii: "{")) else { return false }
        if take(UInt8(ascii: "}")) { return true }
        repeat {
            guard peek() == UInt8(ascii: "\""), let key = string(), take(UInt8(ascii: ":")), body(&self, key) else { return false }
        } while take(UInt8(ascii: ","))
        return take(UInt8(ascii: "}"))
    }

    mutating func elements(_ body: (inout JSONReader) -> Bool) -> Bool {
        guard take(UInt8(ascii: "[")) else { return false }
        if take(UInt8(ascii: "]")) { return true }
        repeat { guard body(&self) else { return false } } while take(UInt8(ascii: ","))
        return take(UInt8(ascii: "]"))
    }

    /// Steps over a value without building it.
    mutating func skip() -> Bool {
        guard let b = peek() else { return false }
        switch b {
        case UInt8(ascii: "\""): return skipString()
        case UInt8(ascii: "{"), UInt8(ascii: "["):
            var depth = 0
            while at < bytes.count {
                switch bytes[at] {
                case UInt8(ascii: "\""): guard skipString() else { return false }; continue
                case UInt8(ascii: "{"), UInt8(ascii: "["): depth += 1
                case UInt8(ascii: "}"), UInt8(ascii: "]"): depth -= 1
                default: break
                }
                at += 1
                if depth == 0 { return true }
            }
            return false
        default: return value() != nil
        }
    }

    private mutating func skipString() -> Bool {
        at += 1
        while at < bytes.count {
            if bytes[at] == UInt8(ascii: "\"") { at += 1; return true }
            at += bytes[at] == UInt8(ascii: "\\") ? 2 : 1
        }
        return false
    }

    private mutating func number() -> Double? {
        let start = at
        var whole = 0, digits = 0
        let negative = at < bytes.count && bytes[at] == UInt8(ascii: "-")
        if negative { at += 1 }
        while at < bytes.count, case let d = bytes[at], d >= 48, d <= 57 { whole = digits < 18 ? whole * 10 + Int(d - 48) : whole; digits += 1; at += 1 }
        guard digits > 0 else { return nil }
        let fraction = at < bytes.count && [UInt8(ascii: "."), UInt8(ascii: "e"), UInt8(ascii: "E")].contains(bytes[at])
        if !fraction, digits < 16 { return Double(negative ? -whole : whole) }
        while at < bytes.count, case let b = bytes[at], b >= 48 && b <= 57 || b == 46 || b == 43 || b == 45 || b | 32 == 101 { at += 1 }
        return Double(String(decoding: bytes[start..<at], as: UTF8.self))
    }

    private mutating func string() -> String? {
        at += 1
        let start = at
        while at < bytes.count {
            let b = bytes[at]
            if b == UInt8(ascii: "\"") {
                at += 1
                return String(decoding: bytes[start..<at - 1], as: UTF8.self)
            }
            if b == UInt8(ascii: "\\") { return escaped(from: start) }
            at += 1
        }
        return nil
    }

    private mutating func escaped(from start: Int) -> String? {
        var out = Array(bytes[start..<at])
        while at < bytes.count {
            let b = bytes[at]
            at += 1
            if b == UInt8(ascii: "\"") { return String(decoding: out, as: UTF8.self) }
            guard b == UInt8(ascii: "\\") else { out.append(b); continue }
            guard at < bytes.count else { return nil }
            let e = bytes[at]
            at += 1
            switch e {
            case UInt8(ascii: "n"): out.append(10)
            case UInt8(ascii: "t"): out.append(9)
            case UInt8(ascii: "r"): out.append(13)
            case UInt8(ascii: "b"): out.append(8)
            case UInt8(ascii: "f"): out.append(12)
            case UInt8(ascii: "u"):
                guard var code = hex4() else { return nil }
                if (0xD800..<0xDC00).contains(code), at + 1 < bytes.count, bytes[at] == UInt8(ascii: "\\"), bytes[at + 1] == UInt8(ascii: "u") {
                    let back = at
                    at += 2
                    if let low = hex4(), (0xDC00..<0xE000).contains(low) { code = 0x10000 + (code - 0xD800) << 10 + (low - 0xDC00) } else { at = back }
                }
                out += String(Character(Unicode.Scalar(code) ?? "\u{FFFD}")).utf8
            case UInt8(ascii: "\""), UInt8(ascii: "\\"), UInt8(ascii: "/"): out.append(e)
            default: return nil
            }
        }
        return nil
    }

    private mutating func hex4() -> UInt32? {
        guard at + 4 <= bytes.count, let v = UInt32(String(decoding: bytes[at..<at + 4], as: UTF8.self), radix: 16) else { return nil }
        at += 4
        return v
    }
}

/// One copy of each id that many rows repeat (a team's, a status's, a person's): ten thousand
/// issues name the same few hundred.
enum Shared {
    private static let pool = OSAllocatedUnfairLock(initialState: Set<String>())

    static func id(_ v: JSON?) -> String? {
        guard case .string(let s)? = v else { return nil }
        guard s.utf8.count > 15 else { return s }  // Short strings live inline.
        return pool.withLock { p in
            if p.count > 20_000 { p.removeAll() }
            return p.insert(s).memberAfterInsert
        }
    }
}
