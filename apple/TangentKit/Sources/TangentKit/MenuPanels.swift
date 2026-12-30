import CoreGraphics
import Foundation

/// Where an in-app menu or popover opens. Rectangles share one space with y growing downwards.
public enum PanelPlacement {
    public enum Side: Sendable { case below, above, leading, trailing }

    public struct Spot: Equatable, Sendable {
        public var frame: CGRect
        /// The panel is shorter than its content, so the content scrolls.
        public var scrolls: Bool
        public init(frame: CGRect, scrolls: Bool) { self.frame = frame; self.scrolls = scrolls }
    }

    /// A panel for a control: on the wanted side, else on the opposite one. It stays inside the
    /// window when it can. A control at the window's edge, or a window too small for the panel,
    /// lets it reach past the window, but never off the screen.
    public static func attached(_ size: CGSize, to control: CGRect, side: Side = .below, gap: CGFloat = 4,
                                window: CGRect, screen: CGRect, maxHeight: CGFloat = .infinity) -> Spot {
        let full = size.height
        let wanted = CGSize(width: min(size.width, screen.width), height: min(full, maxHeight, screen.height))
        let window = window.intersection(screen).isNull ? screen : window.intersection(screen)
        switch side {
        case .below, .above:
            func room(_ s: Side, _ area: CGRect) -> CGFloat { s == .below ? area.maxY - control.maxY - gap : control.minY - gap - area.minY }
            let other: Side = side == .below ? .above : .below
            var chosen = side, height = wanted.height
            if let fit = [(side, window), (other, window), (side, screen), (other, screen)].first(where: { room($0.0, $0.1) >= height }) {
                chosen = fit.0
            } else {
                chosen = room(side, screen) >= room(other, screen) ? side : other
                height = max(0, min(height, room(chosen, screen)))
            }
            let y = chosen == .below ? control.maxY + gap : control.minY - gap - height
            let frame = CGRect(x: alignedX(wanted.width, control, window, screen), y: y, width: wanted.width, height: height)
            return Spot(frame: frame, scrolls: full > height + 0.5)
        case .leading, .trailing:
            let left = control.minX - gap - wanted.width, right = control.maxX + gap
            func fits(_ x: CGFloat, _ area: CGRect) -> Bool { x >= area.minX && x + wanted.width <= area.maxX }
            let order = side == .trailing ? [right, left] : [left, right]
            let x = order.first { fits($0, window) } ?? order.first { fits($0, screen) } ?? order[0]
            let frame = CGRect(x: clamp(x, wanted.width, screen.minX, screen.maxX),
                               y: slidY(control.minY, wanted.height, window, screen), width: wanted.width, height: wanted.height)
            return Spot(frame: frame, scrolls: full > wanted.height + 0.5)
        }
    }

    /// A right-click menu: its corner at the pointer, moved just enough to fit.
    public static func at(_ point: CGPoint, _ size: CGSize, window: CGRect, screen: CGRect, maxHeight: CGFloat = .infinity) -> Spot {
        let wanted = CGSize(width: min(size.width, screen.width), height: min(size.height, maxHeight, screen.height))
        let window = window.intersection(screen).isNull ? screen : window.intersection(screen)
        var x = point.x
        if x + wanted.width > window.maxX { x = point.x - wanted.width }
        if x < window.minX { x = clamp(point.x, wanted.width, window.minX, wanted.width <= window.width ? window.maxX : screen.maxX) }
        return Spot(frame: CGRect(x: clamp(x, wanted.width, screen.minX, screen.maxX), y: slidY(point.y, wanted.height, window, screen),
                                  width: wanted.width, height: wanted.height), scrolls: size.height > wanted.height + 0.5)
    }

    /// Leading edges line up; a control on the right lines up its trailing edge instead.
    private static func alignedX(_ width: CGFloat, _ control: CGRect, _ window: CGRect, _ screen: CGRect) -> CGFloat {
        if control.minX >= window.minX, control.minX + width <= window.maxX { return control.minX }
        if control.maxX - width >= window.minX, control.maxX <= window.maxX { return control.maxX - width }
        return width <= window.width ? clamp(control.minX, width, window.minX, window.maxX) : clamp(control.minX, width, screen.minX, screen.maxX)
    }

    private static func slidY(_ y: CGFloat, _ height: CGFloat, _ window: CGRect, _ screen: CGRect) -> CGFloat {
        let area = height <= window.height ? window : screen
        return clamp(y, height, area.minY, area.maxY)
    }

    private static func clamp(_ v: CGFloat, _ length: CGFloat, _ low: CGFloat, _ high: CGFloat) -> CGFloat { max(low, min(v, high - length)) }
}

/// Moving through a menu with the keyboard.
public struct MenuKeys: Sendable {
    private var typed = ""
    private var last = Date.distantPast
    public init() {}

    /// The next row that can be chosen, wrapping at the ends.
    public static func step(from current: Int?, by delta: Int, choosable: [Int]) -> Int? {
        guard !choosable.isEmpty else { return nil }
        guard let current, let at = choosable.firstIndex(of: current) else { return delta > 0 ? choosable.first : choosable.last }
        return choosable[((at + delta) % choosable.count + choosable.count) % choosable.count]
    }

    /// Type-ahead: letters typed quickly spell the start of a title. Repeating one letter steps
    /// through the rows that start with it.
    public mutating func type(_ key: String, at now: Date = Date(), from current: Int?, titles: [(row: Int, title: String)]) -> Int? {
        let key = key.lowercased()
        typed = now.timeIntervalSince(last) < 0.65 ? typed + key : key
        last = now
        func matches(_ prefix: String) -> [Int] { titles.filter { $0.title.lowercased().hasPrefix(prefix) }.map(\.row) }
        let exact = matches(typed)
        if typed.count > 1, !exact.isEmpty { return exact.contains(current ?? -1) ? current : exact[0] }
        guard Set(typed).count == 1 else { return nil }
        return Self.step(from: current, by: 1, choosable: matches(key))
    }
}

/// The icon and tone of a command that names none itself, read from its wording, so that the
/// same command looks the same in every menu.
public enum MenuWording {
    /// A Lucide icon in the app's catalog. Beside values to pick from, only a phrase that starts
    /// with a verb ("Copy link", "New label…") counts: "Priority" or "Open" is a value there.
    public static func glyph(_ title: String, amongValues: Bool = false) -> String? {
        let t = title.trimmingCharacters(in: CharacterSet(charactersIn: "…. "))
        if amongValues, !title.hasSuffix("…"), !t.contains(" ") || !prefixes.contains(where: { t.hasPrefix($0.0 + " ") }) { return nil }
        if let g = exact[t] { return g }
        return prefixes.first { t == $0.0 || t.hasPrefix($0.0 + " ") }?.1
    }

    public static func isDestructive(_ title: String) -> Bool {
        ["Delete", "Discard", "Revoke"].contains { title == $0 || title == $0 + "…" || title.hasPrefix($0 + " ") }
    }

    private static let exact: [String: String] = [
        "Copy link": "link", "Copy URL": "link", "Open in new tab": "arrow-up-right", "Mark all as read": "square-check",
        "Settings": "settings", "Workspace settings": "settings", "Team settings": "settings", "Cycle settings": "settings",
        "Pipeline settings": "settings", "Customize sidebar": "sliders-horizontal", "Integrations": "layers", "Log out": "log-out",
        "Switch workspace": "arrow-right-left", "Explore teams": "users", "Move up": "chevron-up", "Move down": "chevron-down",
        "Move left": "chevron-left", "Move right": "chevron-right", "Remove from favorites": "star", "Remove favorite": "star",
        "Add to favorites": "star", "New folder": "folder-plus", "Remind me": "calendar-clock", "Snooze": "clock",
        "Description history": "history", "Status": "circle-dot", "Priority": "chart-no-axes-column", "Labels": "tag", "Label": "tag",
        "Assignee": "user-round", "Members": "users", "Teams": "users", "Projects": "box", "Project": "box", "Cycles": "rotate-ccw",
        "Cycle": "rotate-ccw", "Views": "layers", "Triage": "inbox", "Target date": "calendar", "Due date": "calendar",
        "Health": "activity", "Lead": "user-round", "Owner": "user-round", "Visibility": "panel-left", "Badge": "bell",
        "View profile": "user-round", "Clear filters": "x", "Insert variable": "zap",
    ]
    private static let prefixes: [(String, String)] = [
        ("Delete", "trash-2"), ("Discard", "trash-2"), ("Remove", "x"), ("Copy", "copy"), ("Duplicate", "copy"),
        ("New", "plus"), ("Add", "plus"), ("Create", "plus"), ("Rename", "square-pen"), ("Edit", "square-pen"),
        ("Archive", "archive"), ("Unarchive", "undo-2"), ("Restore", "undo-2"), ("Download", "download"), ("Export", "download"),
        ("Refresh", "rotate-ccw"), ("Open", "arrow-up-right"), ("Move to", "corner-down-right"), ("Pin", "pin"), ("Unpin", "pin"),
        ("Subscribe", "bell"), ("Unsubscribe", "bell"), ("Leave", "log-out"), ("Send to", "message-square"),
    ]
}
