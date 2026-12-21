import Foundation

// Wave 13 fixes for the pull request view: Tangent's own colours for agents and people, reaction
// chips that toggle, and which keys reach the hidden page while the pull request covers it.

/// Where a person links their GitHub account, as the app's copy names it (wave 13 fix: it
/// said Settings › Preferences, but the link lives in Settings › Account).
public enum GitHubLinkCopy {
    public static let place = "Settings › Account › Connected accounts"
    public static let reviewAsYourself = "Connect your GitHub account in \(place) to review and merge as yourself."
    public static let turnOnReviews = "Connect your GitHub account in \(place), then turn on personal reviews."
    public static let first = "Connect GitHub in \(place) first"
}

/// Tangent's accent colours. Agents and GitHub
/// people are drawn in these, never in a vendor's brand colour.
public enum TangentPalette {
    public static let accents = ["#EB5757", "#F2994A", "#F2C94C", "#4CB782", "#26B5CE", "#4EA7FC", "#BB87FC", "#8A8F98"]
    /// Colours white text reads on (monograms).
    public static let monogram = ["#EB5757", "#F2994A", "#4CB782", "#26B5CE", "#4EA7FC", "#BB87FC"]

    /// An agent's monogram colour (`PRExtension.knownAgents`, else grey).
    public static func agent(_ agent: String) -> String {
        switch agent {
        case "claude": "#F2994A"
        case "codex": "#4CB782"
        case "linear": "#4EA7FC"
        case "pi": "#BB87FC"
        case "opencode": "#26B5CE"
        default: "#8A8F98"
        }
    }

    /// A stable colour for a GitHub login.
    public static func person(_ login: String) -> String {
        let i = login.lowercased().unicodeScalars.reduce(0) { ($0 &* 31 &+ Int($1.value)) & 0xFFFF } % monogram.count
        return monogram[i]
    }
}

/// Reaction chips toggle, as on GitHub: a tap on one of mine removes it.
public enum PRReactionToggle {
    public enum Action: Equatable, Sendable { case add, remove }

    /// What a tap did: the reaction's id when added, and for a removal whether there was one.
    public struct Outcome: Equatable, Sendable {
        public var action: Action
        public var reactionId: Int?
        public var removed: Bool?
    }

    public static func action(_ content: String, mine: Set<String>) -> Action {
        mine.contains(content) ? .remove : .add
    }

    /// Which reactions are mine: what the server says when it says, else what I did in this
    /// window (it can't tell otherwise).
    public static func mine(server: Set<String>?, remembered: Set<String>) -> Set<String> {
        server ?? remembered
    }

    /// What I did, remembered until the server says: `content` is now mine or not.
    public static func remember(_ action: Action, _ content: String, in set: Set<String>) -> Set<String> {
        var s = set
        if action == .add { s.insert(content) } else { s.remove(content) }
        return s
    }

    /// `my_reactions` (or `viewer_reactions`) as a list of reaction names; nil when absent.
    static func decodeMine<K: CodingKey>(_ c: KeyedDecodingContainer<K>, _ keys: K...) -> Set<String>? {
        for k in keys {
            if let list = (try? c.decodeIfPresent([String].self, forKey: k)) ?? nil { return Set(list.compactMap(PRReaction.name)) }
        }
        return nil
    }
}

/// What a key does while the pull request view covers the page (wave 13 fix): the hidden list
/// or issue must not act on it. Keys that work everywhere (closing with Esc, tabs, the agent
/// chat, help) still run; typing goes to the view's own fields; menu shortcuts (⌘C, ⌘Q, ⌘,)
/// and scrolling keys go on to the system; every other shortcut is dropped.
public enum PROverlayKeys {
    public enum Route: Equatable, Sendable {
        /// Run the app's own shortcut handler.
        case handle
        /// Skip it; the system (menus, text fields, scroll views) gets the key.
        case passToSystem
        /// Drop it: no page shortcut acts under the pull request.
        case swallow
    }

    /// Arrows, Space, Page Up/Down, Home, End and Tab scroll or move focus in the view itself.
    static let escape: UInt16 = 53
    static let systemKeyCodes: Set<UInt16> = [123, 124, 125, 126, 49, 116, 121, 115, 119, 48]
    /// ⌘ shortcuts that don't touch the page: the agent chat, help, tabs, back and forward.
    static let appWideCommandKeys: Set<String> = ["j", "/", "t", "w", "[", "]", "1", "2", "3", "4", "5", "6", "7", "8", "9"]

    public static func route(key: String, keyCode: UInt16, command: Bool, shift: Bool, option: Bool, control: Bool, typing: Bool) -> Route {
        if keyCode == escape { return .handle }
        if typing {
            // The palette (⌘K) would act on the hidden page's selection.
            if command && key == "k" { return .passToSystem }
            return .handle
        }
        if command {
            return !option && !control && !shift && appWideCommandKeys.contains(key) ? .handle : .passToSystem
        }
        if option || control { return .passToSystem }
        if systemKeyCodes.contains(keyCode) { return .passToSystem }
        if key == "?" { return .handle }
        return .swallow
    }
}

/// `DELETE …/reactions`'s answer: `{removed, id?, comment_id, content}`.
public struct PRReactionRemoval: Decodable, Equatable, Sendable {
    public var removed: Bool
    public var id: Int?
    public var commentId: Int
    public var content: String?
}
