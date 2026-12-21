import CoreGraphics
import Testing
@testable import TangentKit

/// Wave 27 fix: the pointer resting on the list's pinned group header belongs to the header (its
/// own count tooltip), never to the row scrolled underneath it.
@Test func theStickyHeaderOwnsThePointsItCovers() {
    let one = StickyBands(count: 1, bandHeight: 36, shift: 0)
    #expect(one.covers(y: 0) && one.covers(y: 35.5))
    #expect(!one.covers(y: 36) && !one.covers(y: -1), "below the header is the rows'")
    #expect(one.band(atY: 10) == 0 && one.band(atY: 40) == nil)
    // Group and sub-group pinned together: two bands.
    let two = StickyBands(count: 2, bandHeight: 36, shift: 0)
    #expect(two.band(atY: 20) == 0 && two.band(atY: 50) == 1 && two.band(atY: 72) == nil)
    #expect(two.rect(of: 1, width: 400) == CGRect(x: 0, y: 36, width: 400, height: 36))
    // The next group pushes it up by 20: the bottom 20 points show the rows again.
    let pushed = StickyBands(count: 1, bandHeight: 36, shift: -20)
    #expect(pushed.covers(y: 15) && pushed.band(atY: 15) == 0)
    #expect(!pushed.covers(y: 16) && pushed.band(atY: 20) == nil, "the uncovered strip is the rows'")
    #expect(pushed.rect(of: 0, width: 300).minY == -20)
    #expect(StickyBands(count: 0, bandHeight: 36, shift: 0).band(atY: 1) == nil)
}
