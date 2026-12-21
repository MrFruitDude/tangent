import Foundation

/// The right-click menu of an issue, the same on a list row and a board card (macOS): the
/// properties first in the order their keys are learnt (status, assignee, priority, labels),
/// then where the issue sits, then quick actions, then the destructive ones last. Every entry
/// shows the key that does the same from the list, from `Shortcuts`, so the menu teaches them.
public enum IssueContextMenu {
    public enum Action: String, CaseIterable, Sendable {
        case status, assignee, priority, labels
        case project, milestone, cycle, estimate, dueDate
        case assignToMe, parent, subscribe, copyID, copyBranch
        case moveTeam, archive, delete
    }

    public struct Entry: Equatable, Sendable {
        public let action: Action
        public let title: String
        /// The key label ("⇧P"), nil when the action has no key.
        public let shortcut: String?
        /// A Lucide icon name from the app's set.
        public let icon: String
    }

    /// The menu for `count` issues (the right-clicked one, or the selection holding it).
    /// `mayRestructure`: none of them reached me only through a share (TEAM-17), so they may
    /// move between projects, cycles, parents and teams, and be archived or deleted.
    /// `allSubscribed`: I follow every one, so the entry unsubscribes. `nil` is a separator.
    public static func entries(count: Int, mayRestructure: Bool, allSubscribed: Bool) -> [Entry?] {
        func e(_ a: Action, _ title: String, _ key: String?, _ icon: String) -> Entry {
            Entry(action: a, title: title, shortcut: key.flatMap(Shortcuts.label), icon: icon)
        }
        var out: [Entry?] = [
            e(.status, "Status…", "status", "circle-dot-dashed"),
            e(.assignee, "Assignee…", "assignee", "user-round"),
            e(.priority, "Priority…", "priority", "chart-no-axes-column"),
            e(.labels, "Labels…", "labels", "tag"),
            nil,
        ]
        if mayRestructure {
            out += [e(.project, "Project…", "project", "box"), e(.milestone, "Milestone…", "milestone", "diamond"), e(.cycle, "Cycle…", "cycle", "rotate-ccw")]
        }
        out += [e(.estimate, "Estimate…", "estimate", "target"), e(.dueDate, "Due date…", "due-date", "calendar"), nil]
        out.append(e(.assignToMe, "Assign to me", "assign-me", "user-round"))
        if mayRestructure { out.append(e(.parent, "Set parent issue…", "parent", "corner-down-right")) }
        out.append(e(.subscribe, allSubscribed ? "Unsubscribe" : "Subscribe", "subscribe", "bell"))
        if count == 1 {
            out += [e(.copyID, "Copy issue ID", "copy-id", "copy"), e(.copyBranch, "Copy git branch name", "copy-branch", "git-branch")]
        }
        if mayRestructure {
            out += [nil,
                    Entry(action: .moveTeam, title: "Move to team…", shortcut: "⌘⇧M", icon: "users"),
                    e(.archive, count == 1 ? "Archive issue" : "Archive \(count) issues", nil, "archive"),
                    e(.delete, count == 1 ? "Delete issue" : "Delete \(count) issues", nil, "trash-2")]
        }
        return out
    }

    /// A key label as an AppKit key equivalent: the key and its modifiers ("⌘⇧." → "." with
    /// command and shift). `nil` for labels AppKit cannot show as one key (several keys).
    public struct KeyEquivalent: Equatable, Sendable {
        public let key: String
        public let command: Bool
        public let shift: Bool
        public let option: Bool
    }

    public static func keyEquivalent(_ label: String) -> KeyEquivalent? {
        var command = false, shift = false, option = false
        var rest = Substring(label)
        while let c = rest.first, "⌘⇧⌥".contains(c) {
            if c == "⌘" { command = true } else if c == "⇧" { shift = true } else { option = true }
            rest = rest.dropFirst()
        }
        guard rest.count == 1 else { return nil }
        return KeyEquivalent(key: rest.lowercased(), command: command, shift: shift, option: option)
    }
}

/// A title put inside a sentence ("Group by …"): its first word in lower case, unless that word
/// is an acronym ("SLA status" stays "SLA status", "Due date" becomes "due date").
public enum MenuText {
    public static func inSentence(_ title: String) -> String {
        let first = title.prefix { !$0.isWhitespace }
        let letters = first.filter(\.isLetter)
        if letters.count > 1, letters.allSatisfy(\.isUppercase) { return title }
        return title.prefix(1).lowercased() + title.dropFirst()
    }
}
