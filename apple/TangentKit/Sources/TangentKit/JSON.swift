import Foundation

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

/// Fast paths for hot decoding. `JSONSerialization` is several times faster than
/// `JSONDecoder` for untyped trees, and converting its output to `JSON` is a single pass.
public enum FastJSON {
    public static func parse(_ data: Data) -> JSON? {
        guard let any = try? JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed]) else { return nil }
        return convert(any)
    }

    public static func parseRow(_ data: Data) -> Row? { parse(data)?.object }

    static func convert(_ any: Any) -> JSON {
        switch any {
        case let s as String: return .string(s)
        case let n as NSNumber:
            if CFGetTypeID(n) == CFBooleanGetTypeID() { return .bool(n.boolValue) }
            return .number(n.doubleValue)
        case let d as [String: Any]:
            var o = [String: JSON](minimumCapacity: d.count)
            for (k, v) in d { o[k] = convert(v) }
            return .object(o)
        case let a as [Any]: return .array(a.map(convert))
        default: return .null
        }
    }
}
