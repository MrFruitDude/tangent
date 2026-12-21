import Foundation

/// The detail view of an attachment that an integration filled in through the API: a list of
/// messages (a support thread, an alert's events) and a list of name–value attributes.
///
/// Integrations put it in the attachment's `metadata`:
///
///     { "messages":   [{ "subject": "…", "body": "…", "author": "…", "timestamp": "2026-12-01T10:00:00Z" }],
///       "attributes": [{ "name": "Severity", "value": "High" }] }
///
/// Every key is optional; messages need a `body` and attributes a `name` and `value` (numbers
/// and booleans are shown as text). Anything else in `metadata` is left alone.
public struct AttachmentDetail: Equatable, Sendable {
    public struct Message: Equatable, Sendable, Identifiable {
        public let id: Int
        public let subject: String?
        public let body: String
        public let author: String?
        public let date: Date?
    }

    public struct Attribute: Equatable, Sendable, Identifiable {
        public let id: Int
        public let name: String
        public let value: String
    }

    public let messages: [Message]
    public let attributes: [Attribute]

    public var isEmpty: Bool { messages.isEmpty && attributes.isEmpty }

    public init(metadata: Row) {
        let text = { (v: JSON?) -> String? in
            switch v {
            case .string(let s): s.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : s
            case .number(let n): n.rounded() == n && abs(n) < 1e15 ? String(Int(n)) : String(n)
            case .bool(let b): b ? "Yes" : "No"
            default: nil
            }
        }
        messages = (metadata["messages"]?.array ?? []).enumerated().compactMap { i, m in
            guard let o = m.object, let body = text(o["body"]) else { return nil }
            return Message(id: i, subject: text(o["subject"]), body: body, author: text(o["author"]), date: Dates.parse(o["timestamp"]?.string))
        }
        attributes = (metadata["attributes"]?.array ?? []).enumerated().compactMap { i, a in
            guard let o = a.object, let name = text(o["name"]), let value = text(o["value"]) else { return nil }
            return Attribute(id: i, name: name, value: value)
        }
    }
}

/// Relative dates inside attachment subtitles. An integration writes `{{date:<ISO 8601>}}`
/// and every viewer reads it relative to their own clock: "Updated {{date:2026-12-01T10:00:00Z}}"
/// shows as "Updated 2 days ago", and stays current without the integration rewriting it.
public enum RelativeDates {
    static let open = "{{date:"
    static let close = "}}"

    /// `date` relative to `now`: "2 days ago", "in 3 hours", "yesterday", "now".
    public static func string(for date: Date, now: Date = Date(), locale: Locale = .current) -> String {
        let formatter = RelativeDateTimeFormatter()
        formatter.locale = locale
        formatter.unitsStyle = .full
        formatter.dateTimeStyle = .named
        // Within a minute reads as "now", not "in 0 seconds".
        return abs(date.timeIntervalSince(now)) < 60 ? formatter.localizedString(from: DateComponents(second: 0)) : formatter.localizedString(for: date, relativeTo: now)
    }

    /// `text` with each `{{date:…}}` replaced by a relative date. Tokens whose date does not
    /// parse are left as they are, so mistakes stay visible.
    public static func expand(_ text: String, now: Date = Date(), locale: Locale = .current) -> String {
        guard text.contains(open) else { return text }
        var out = ""
        var rest = Substring(text)
        while let start = rest.range(of: open) {
            out += rest[..<start.lowerBound]
            let after = rest[start.upperBound...]
            guard let end = after.range(of: close) else {
                out += rest[start.lowerBound...]
                return out
            }
            let raw = String(after[..<end.lowerBound]).trimmingCharacters(in: .whitespaces)
            if let date = Dates.parse(raw) {
                out += string(for: date, now: now, locale: locale)
            } else {
                out += rest[start.lowerBound..<end.upperBound]
            }
            rest = after[end.upperBound...]
        }
        out += rest
        return out
    }
}

extension Attachment {
    /// The messages and attributes an integration attached (see `AttachmentDetail`).
    public var detail: AttachmentDetail { AttachmentDetail(metadata: metadata) }

    /// The subtitle with `{{date:…}}` tokens shown relative to `now`.
    public func displaySubtitle(now: Date = Date(), locale: Locale = .current) -> String? {
        subtitle.map { RelativeDates.expand($0, now: now, locale: locale) }
    }
}

/// What clicking (or tapping) an attachment row does.
public enum AttachmentClick: Equatable, Sendable {
    /// Show its detail sheet: the integration filled in messages or attributes.
    case showDetail
    /// Open a server file, which needs the session's token (a downloaded copy).
    case openFile(String)
    /// Open its link in the browser.
    case openLink(URL)
    /// Nothing to open.
    case none
}

extension Attachment {
    /// The click on this attachment's row: details first, else its file or link.
    public var click: AttachmentClick {
        if !detail.isEmpty { return .showDetail }
        guard let url else { return .none }
        if kind == .file { return .openFile(url) }
        return URL(string: url).map { .openLink($0) } ?? .none
    }
}
