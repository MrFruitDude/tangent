import XCTest
@testable import TangentKit

/// Desktop look pass round 6.
final class LookRound6Tests: XCTestCase {
    /// Picking an entry the section list already shows whole never moves the list; one cut by an
    /// edge or out of view is scrolled in with room. Round 5 nudged the list 6 pt for
    /// Notifications (y 799–827 in a 0–846 list, within 24 pt of the bottom).
    func testSettingsListLeavesAnEntryInViewAlone() {
        XCTAssertNil(SettingsListScroll.offset(row: 799, height: 28, visibleTop: 0, visibleHeight: 846, room: 24))
        XCTAssertNil(SettingsListScroll.offset(row: 0, height: 28, visibleTop: 0, visibleHeight: 846, room: 24), "the first entry at the top edge")
        // Scrolled 178, an entry starting right at the top edge stays too.
        XCTAssertNil(SettingsListScroll.offset(row: 178, height: 28, visibleTop: 178, visibleHeight: 846, room: 24))
        // Cut at the top (under the pinned back link): room above it.
        XCTAssertEqual(SettingsListScroll.offset(row: 170, height: 28, visibleTop: 178, visibleHeight: 846, room: 24), 146)
        // Below the fold (a team at the list's end): room below it.
        XCTAssertEqual(SettingsListScroll.offset(row: 956, height: 28, visibleTop: 0, visibleHeight: 846, room: 24), 162)
    }

    /// Both edges of the list draw a hairline while an entry continues past them, and never for
    /// the room below the last entry alone.
    func testSettingsListEdges() {
        // At the top of a list taller than its window: the bottom edge only.
        XCTAssertEqual(SettingsListScroll.edges(visibleTop: 0, visibleHeight: 846, lastBottom: 1000).top, false)
        XCTAssertEqual(SettingsListScroll.edges(visibleTop: 0, visibleHeight: 846, lastBottom: 1000).bottom, true)
        // Scrolled to the end, with the room below the last entry in view: the top edge only.
        XCTAssertEqual(SettingsListScroll.edges(visibleTop: 178, visibleHeight: 846, lastBottom: 1000).top, true)
        XCTAssertEqual(SettingsListScroll.edges(visibleTop: 178, visibleHeight: 846, lastBottom: 1000).bottom, false)
        // Part way: both.
        let mid = SettingsListScroll.edges(visibleTop: 80, visibleHeight: 846, lastBottom: 1000)
        XCTAssertTrue(mid.top && mid.bottom)
        // A list that fits: neither.
        let fits = SettingsListScroll.edges(visibleTop: 0, visibleHeight: 846, lastBottom: 600)
        XCTAssertFalse(fits.top || fits.bottom)
    }

    /// A disabled "off" switch in dark has the enabled off track's contrast on the card: ink at
    /// `disabledSwitchOffTrackDark` over #19191B comes out at the system's #303031 (round 5's
    /// #1C1C1E was 1.03:1 against the card).
    func testDisabledOffTrackShowsInDark() {
        let card = SharedLook.panelRaised.dark, ink = SharedLook.text.dark
        func over(_ fg: UInt32, _ bg: UInt32, _ a: Double) -> UInt32 {
            func c(_ v: UInt32, _ s: UInt32) -> UInt32 { UInt32((Double((v >> s) & 0xFF) * a + Double((bg >> s) & 0xFF) * (1 - a)).rounded()) << s }
            return c(fg, 16) | c(fg, 8) | c(fg, 0)
        }
        let track = over(ink, card, SharedLook.disabledSwitchOffTrackDark)
        let system: UInt32 = 0x303031
        XCTAssertLessThan(abs(Int((track >> 16) & 0xFF) - Int((system >> 16) & 0xFF)), 3, String(format: "track #%06X", track))
        XCTAssertGreaterThan(SharedLook.contrast(track, card), 1.2)
        XCTAssertLessThan(SharedLook.contrast(SharedLook.groupBand.dark, card), 1.1, "round 5's track")
        // The knob (ink 3 at its disabled opacity) stays apart from the track, and well below
        // the enabled knob's near-white, so the switch still reads as disabled.
        let knob = over(SharedLook.text3.dark, track, SharedLook.disabledSwitchKnob.dark)
        XCTAssertGreaterThan(SharedLook.contrast(knob, track), 1.4)
        XCTAssertLessThan(SharedLook.contrast(knob, card), SharedLook.contrast(0xE0E0E0, card) / 2)
    }
}
