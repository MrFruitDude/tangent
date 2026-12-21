import CoreGraphics

/// Where the list's pinned group header sits, for hit tests: `count` bands of `bandHeight`,
/// stacked from the top of a header `height` tall, all moved by `shift` (zero or negative, while
/// the next group's band pushes the pinned one out). The Mac list uses it so a click lands on
/// the right band and the pointer resting on the header never reaches the row scrolled beneath.
public struct StickyBands: Equatable, Sendable {
    public var count: Int
    public var bandHeight: CGFloat
    public var shift: CGFloat

    public init(count: Int, bandHeight: CGFloat, shift: CGFloat) {
        self.count = count
        self.bandHeight = bandHeight
        self.shift = shift
    }

    /// The header's height (its frame), before the push.
    public var height: CGFloat { CGFloat(count) * bandHeight }

    /// Whether a point `y` down from the header's top is on the drawn header, not on the rows:
    /// while pushed, the strip at the bottom of the frame shows the rows again.
    public func covers(y: CGFloat) -> Bool { count > 0 && y >= 0 && y < height + min(shift, 0) }

    /// The band at `y` (0 is the top one), or nil when `y` is not on the drawn header.
    public func band(atY y: CGFloat) -> Int? {
        guard covers(y: y), bandHeight > 0 else { return nil }
        let i = Int(((y - shift) / bandHeight).rounded(.down))
        return (0..<count).contains(i) ? i : nil
    }

    /// Band `i`'s rect in header coordinates, `width` wide.
    public func rect(of i: Int, width: CGFloat) -> CGRect {
        CGRect(x: 0, y: CGFloat(i) * bandHeight + shift, width: width, height: bandHeight)
    }
}
