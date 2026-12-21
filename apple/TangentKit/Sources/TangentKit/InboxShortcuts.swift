import Foundation

// Inbox keyboard and menu decisions kept out of the views so they can be tested: which issue
// the S, P, A, L and ⇧S keys act on, how a row-menu item shows its shortcut or preset time in
// a native menu, and which row is selected after the open notification leaves the list.

/// An issue edit the inbox row menu advertises with a key.
public enum InboxIssueKey: String, CaseIterable, Sendable {
    case status, priority, assignee, labels, subscription

    /// S, P, A, L, and ⇧S for subscribing. `key` is the lowercased character.
    public init?(key: String, shift: Bool) {
        switch (key, shift) {
        case ("s", false): self = .status
        case ("p", false): self = .priority
        case ("a", false): self = .assignee
        case ("l", false): self = .labels
        case ("s", true): self = .subscription
        default: return nil
        }
    }

    /// The hint the row menu shows for it.
    public var hint: String {
        switch self {
        case .status: "S"
        case .priority: "P"
        case .assignee: "A"
        case .labels: "L"
        case .subscription: "⇧S"
        }
    }
}

extension Workspace {
    /// The issue an inbox key acts on: the selected notification's, when that issue is in the
    /// replica. Nil with nothing selected, or for a notification without an issue.
    public func inboxIssue(selected notificationId: String?) -> String? {
        guard let id = notificationId, let issueId = notifications[id]?.issueId, issues[issueId] != nil else { return nil }
        return issueId
    }

    /// The notification to show after an action (snooze, delete) changed the list from
    /// `before` to `after`: the same one while it is still listed, else the row that took its
    /// place (the next one, or the previous at the end), or nil when the list is empty.
    public static func inboxSelection(before: [InboxEntry], after: [InboxEntry], selection: String?) -> String? {
        guard let selection else { return nil }
        if let kept = after.first(where: { $0.ids.contains(selection) }) { return kept.id }
        guard !after.isEmpty else { return nil }
        let listed = Set(after.map(\.id))
        guard let i = before.firstIndex(where: { $0.ids.contains(selection) }) else { return nil }
        // The first row after the old one that is still listed, else the last before it.
        if let next = before[(i + 1)...].first(where: { listed.contains($0.id) }) { return next.id }
        return before[..<i].last(where: { listed.contains($0.id) })?.id ?? after.first?.id
    }
}

/// How a row-menu item reads in a native menu, where only real key equivalents sit at the
/// right edge: a single key (U, H, S, ⌫, ⇧S) becomes the key equivalent; a submenu cannot show
/// one, so its key goes in parentheses after the title; anything else (a preset's time) is
/// part of the title. The in-window preview draws the same title and hint, so both match.
public struct MenuItemLabel: Equatable, Sendable {
    public enum Key: Equatable, Sendable { case character(Character), delete }

    public var title: String
    public var key: Key?
    public var shift = false
    /// What is drawn at the right edge: "U", "⇧S", "⌫"; nil when there is no key equivalent.
    public var hint: String?

    public init(title: String, shortcut: String?, submenu: Bool) {
        self.title = title
        guard let s = shortcut?.trimmingCharacters(in: .whitespaces), !s.isEmpty else { return }
        let parsed = Self.key(s)
        if let parsed, !submenu {
            key = parsed.key
            shift = parsed.shift
            hint = s
        } else if parsed != nil {
            self.title = "\(title) (\(s))"
        } else {
            self.title = "\(title) · \(s)"
        }
    }

    /// "U" → u, "⇧S" → shift-s, "⌫" → delete; nil for anything that is not one key.
    static func key(_ s: String) -> (key: Key, shift: Bool)? {
        if s == "⌫" { return (.delete, false) }
        var rest = Substring(s)
        var shift = false
        if rest.first == "⇧" { shift = true; rest = rest.dropFirst() }
        guard rest.count == 1, let c = rest.first, c.isLetter || c.isNumber else { return nil }
        return (.character(Character(c.lowercased())), shift)
    }
}
