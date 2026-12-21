import Foundation

// Undo in a page editor that co-editors write into (DOC-07). A co-editor's change is put into
// the editor's text directly, not through the text system's undo, so ⌘Z only ever undoes my own
// edits. The text system's undo steps remember ranges of the text, though: a
// change put in before or inside text they would touch moves that text under them, and ⌘Z
// would then change the wrong characters. `CoEditUndoGuard` tracks how far my undo and redo
// steps reach and says when an incoming change lands inside that, so the editor clears its undo
// history instead of corrupting the page.

/// The one span that differs between two texts (UTF-16), and what replaces it.
public struct TextSplice: Equatable, Sendable {
    /// The changed span in the old text.
    public var range: NSRange
    /// What goes in its place.
    public var replacement: String
    /// `replacement`'s length in UTF-16 units.
    public var length: Int { (replacement as NSString).length }

    public init(range: NSRange, replacement: String) {
        self.range = range
        self.replacement = replacement
    }

    /// The span from the first to the last character that differ; nil when the texts are equal.
    public init?(from old: String, to new: String) {
        let o = old as NSString, n = new as NSString
        var pre = 0
        while pre < o.length, pre < n.length, o.character(at: pre) == n.character(at: pre) { pre += 1 }
        var suf = 0
        while suf < o.length - pre, suf < n.length - pre, o.character(at: o.length - 1 - suf) == n.character(at: n.length - 1 - suf) { suf += 1 }
        let range = NSRange(location: pre, length: o.length - pre - suf)
        let replacement = n.substring(with: NSRange(location: pre, length: n.length - pre - suf))
        guard range.length > 0 || !replacement.isEmpty else { return nil }
        self.init(range: range, replacement: replacement)
    }

    /// Where offset `x` of the old text is in the new one: after the span it moves with the
    /// text; inside it, it stays unless the new span is shorter.
    public func map(_ x: Int) -> Int {
        if x >= NSMaxRange(range) { return x + length - range.length }
        return min(x, range.location + length)
    }

    /// A selection moved along with the text around it.
    public func map(_ r: NSRange) -> NSRange {
        let s = map(r.location), e = map(NSMaxRange(r))
        return NSRange(location: s, length: max(0, e - s))
    }
}

/// How far the editor's undo and redo steps reach (DOC-07).
public struct CoEditUndoGuard: Equatable, Sendable {
    /// Every undo or redo step only touches text before this offset of the current text.
    public private(set) var reach = 0

    public init() {}

    /// A change of mine, through the text system (typing, paste, formatting, undo, redo):
    /// `range` of the text before became `length` units.
    public mutating func local(_ range: NSRange, length: Int) {
        let delta = length - range.length
        let moved = reach >= NSMaxRange(range) ? reach + delta : (reach > range.location ? range.location + length : reach)
        reach = max(moved, range.location + length)
    }

    /// A co-editor's change put into the text, outside undo. True when it starts before the
    /// reach of my undo steps: the editor must clear its undo history (and `reset`). A change
    /// after it moves nothing my steps would touch, so my history stays.
    public mutating func remote(_ range: NSRange, length: Int) -> Bool {
        guard range.location < reach else { return false }
        reset()
        return true
    }

    /// The undo history was cleared.
    public mutating func reset() { reach = 0 }
}
