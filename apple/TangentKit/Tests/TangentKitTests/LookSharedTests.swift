import XCTest
@testable import TangentKit

/// The shared look, round 2.
final class LookSharedTests: XCTestCase {
    func testHairlineIsOneDevicePixel() {
        XCTAssertEqual(SharedLook.hairline(scale: 1), 1)
        XCTAssertEqual(SharedLook.hairline(scale: 2), 0.5)
        // Never thinner than half a point, and a nonsense scale reads as 1x.
        XCTAssertEqual(SharedLook.hairline(scale: 3), 0.5)
        XCTAssertEqual(SharedLook.hairline(scale: 0), 1)
    }

    func testPageRowsStartOnTheBandTitleEdge() {
        // Round 1 drew rows at the 8 pt inset and band titles 12 pt further in.
        XCTAssertEqual(SharedLook.pageRowContentLeading, SharedLook.bandInset + SharedLook.bandTitlePadding)
        XCTAssertEqual(SharedLook.pageRowContentLeading, 20)
        XCTAssertEqual(SharedLook.pageRowHeight, 44)
    }

    func testSettingsRowsAreTheCanvasHeight() {
        XCTAssertEqual(SharedLook.settingsRowMinHeight, 48)
    }

    func testContrastRatio() {
        XCTAssertEqual(SharedLook.contrast(0x000000, 0xFFFFFF), 21, accuracy: 0.01)
        XCTAssertEqual(SharedLook.contrast(0x777777, 0x777777), 1, accuracy: 0.0001)
        XCTAssertEqual(SharedLook.contrast(0xFFFFFF, 0x000000), SharedLook.contrast(0x000000, 0xFFFFFF))
    }

    func testDisabledButtonLabelsReachThreeToOne() {
        // The disabled look is the raised fill with the label in ink 3, on the raised fill and
        // where a button sits straight on the panel.
        let ink = SharedLook.disabledText
        for bg in [SharedLook.panelRaised, SharedLook.panel] {
            XCTAssertGreaterThanOrEqual(SharedLook.contrast(ink.light, bg.light), 3, "light on #\(String(bg.light, radix: 16))")
            XCTAssertGreaterThanOrEqual(SharedLook.contrast(ink.dark, bg.dark), 3, "dark on #\(String(bg.dark, radix: 16))")
        }
    }

    func testDarkInkThreeReadsOnCardsAndBands() {
        XCTAssertEqual(SharedLook.text3.dark, 0x8A8F98)
        // Was #68686C: about 3:1 on a card. Now body-text contrast on cards, bands and the panel.
        XCTAssertLessThan(SharedLook.contrast(0x68686C, SharedLook.panelRaised.dark), 3.5)
        for bg in [SharedLook.panelRaised, SharedLook.groupBand, SharedLook.subgroupBand, SharedLook.panel] {
            XCTAssertGreaterThanOrEqual(SharedLook.contrast(SharedLook.text3.dark, bg.dark), 4.5, "dark on #\(String(bg.dark, radix: 16))")
        }
        // Ink 3 stays fainter than ink 2.
        XCTAssertLessThan(SharedLook.contrast(SharedLook.text3.dark, SharedLook.panel.dark), SharedLook.contrast(SharedLook.text2.dark, SharedLook.panel.dark))
    }

    func testBandsAreNeutralAndSubGroupsLighter() {
        func isGrey(_ c: UInt32) -> Bool {
            let r = Int((c >> 16) & 0xFF), g = Int((c >> 8) & 0xFF), b = Int(c & 0xFF)
            return max(r, g, b) - min(r, g, b) <= 2
        }
        for c in [SharedLook.groupBand.light, SharedLook.groupBand.dark, SharedLook.subgroupBand.light, SharedLook.subgroupBand.dark] {
            XCTAssertTrue(isGrey(c), String(c, radix: 16))
        }
        // Lighter means closer to the panel than the group band is.
        XCTAssertLessThan(SharedLook.contrast(SharedLook.subgroupBand.light, SharedLook.panel.light), SharedLook.contrast(SharedLook.groupBand.light, SharedLook.panel.light))
        XCTAssertLessThan(SharedLook.contrast(SharedLook.subgroupBand.dark, SharedLook.panel.dark), SharedLook.contrast(SharedLook.groupBand.dark, SharedLook.panel.dark))
    }

    func testMenuActiveRowAndKeyCapsShowInDark() {
        let menu = SharedLook.panelRaised.dark
        XCTAssertGreaterThanOrEqual(SharedLook.contrast(SharedLook.menuActive.dark, menu), 1.25)
        // A key cap's edge shows on the menu and on the active row.
        XCTAssertGreaterThanOrEqual(SharedLook.contrast(SharedLook.keycapBorder.dark, menu), 1.5)
        XCTAssertGreaterThanOrEqual(SharedLook.contrast(SharedLook.keycapBorder.dark, SharedLook.menuActive.dark), 1.25)
        XCTAssertGreaterThan(SharedLook.scrimOpacity.dark, SharedLook.scrimOpacity.light)
    }
}
