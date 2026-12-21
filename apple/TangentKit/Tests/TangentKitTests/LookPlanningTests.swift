import Testing
@testable import TangentKit

// Look and interaction pass, planning area.

@Test func timelineUnitLabelStaysNamedInFull() {
    // December starts at x 0, January at x 310; "December 2026" is 90 wide.
    let w = 90.0
    #expect(TimelineScale.stickyLabelX(tickX: 0, nextTickX: 310, visibleMinX: 0, labelWidth: w) == 6, "in view: just after its tick")
    #expect(TimelineScale.stickyLabelX(tickX: 0, nextTickX: 310, visibleMinX: 40, labelWidth: w) == 46,
            "before: drawn at 6 and cut to \"er 2026\" by the visible edge at 40")
    #expect(TimelineScale.stickyLabelX(tickX: 0, nextTickX: 310, visibleMinX: 250, labelWidth: w) == 214,
            "near the next unit it is pushed out instead of running into \"January 2027\"")
    #expect(TimelineScale.stickyLabelX(tickX: 0, nextTickX: 310, visibleMinX: 400, labelWidth: w) == 214, "and stays with its unit once that has scrolled away")
    #expect(TimelineScale.stickyLabelX(tickX: 310, nextTickX: nil, visibleMinX: 400, labelWidth: w) == 406, "the last unit pins to the edge")
    #expect(TimelineScale.stickyLabelX(tickX: 0, nextTickX: 50, visibleMinX: 30, labelWidth: w) == 6, "never left of its own tick when the unit is narrower than its label")
}
