import XCTest
@testable import TangentKit

/// Desktop look pass round 4.
final class LookRound4Tests: XCTestCase {
    /// The round face is a theme role: the built-in themes carry the app's tokens exactly, and
    /// every other theme gets a face derived from its own colours (round 3 drew the default grey
    /// face in every theme).
    func testRoundFaceFollowsTheTheme() {
        let light = ThemePresets.light[0].palette, dark = ThemePresets.dark[0].palette
        XCTAssertEqual(light[.roundFaceFill], SharedLook.roundFaceFill.light)
        XCTAssertEqual(light[.roundFaceBorder], SharedLook.roundFaceBorder.light)
        XCTAssertEqual(light[.roundFaceOn], SharedLook.roundFaceOn.light)
        XCTAssertEqual(dark[.roundFaceFill], SharedLook.roundFaceFill.dark)
        XCTAssertEqual(dark[.roundFaceBorder], SharedLook.roundFaceBorder.dark)
        XCTAssertEqual(dark[.roundFaceOn], SharedLook.roundFaceOn.dark)

        let midnight = ThemePresets.named("midnight")!.palette
        XCTAssertNotEqual(midnight[.roundFaceFill], SharedLook.roundFaceFill.dark)
        XCTAssertNotEqual(midnight[.roundFaceBorder], SharedLook.roundFaceBorder.dark)
        // It still shows on its own panel, as the default face does on #111113.
        XCTAssertGreaterThan(SharedLook.contrast(midnight[.roundFaceBorder], midnight[.panel]), 1.5)
        XCTAssertGreaterThan(SharedLook.contrast(midnight[.roundFaceFill], midnight[.panel]), 1.15)
        XCTAssertNotEqual(midnight[.roundFaceOn], midnight[.roundFaceFill])

        // Every preset and a custom theme set every role, so `AccountRuntime.pick` can remap
        // each token pair.
        for p in ThemePresets.all { for role in ThemeRole.allCases { XCTAssertNotNil(p.palette.colors[role], "\(p.id) \(role)") } }
        let custom = CustomTheme(dark: true, base: 0x101820, accent: 0x4CC38A, contrast: 50).palette
        for role in ThemeRole.allCases { XCTAssertNotNil(custom.colors[role], "custom \(role)") }
        XCTAssertGreaterThan(SharedLook.contrast(custom[.roundFaceBorder], custom[.panel]), 1.5)

        // Each built-in pair maps to exactly one role: the light and dark pair of the round
        // face is unique among the theme roles.
        let pairs = ThemeRole.allCases.map { UInt64(light[$0]) << 32 | UInt64(dark[$0]) }
        let face = UInt64(SharedLook.roundFaceFill.light) << 32 | UInt64(SharedLook.roundFaceFill.dark)
        XCTAssertEqual(pairs.filter { $0 == face }.count, 1)
    }

    /// Axis labels under a dashboard bar chart keep to their bar's share of the plot, with a
    /// gap; a share too narrow to read prints every n-th label instead.
    func testChartAxisLabelsFit() {
        // 1040 pt window, two tiles: about 340 pt of plot for six assignees.
        let six = ChartAxisLabels.fit(width: 340, count: 6)
        XCTAssertEqual(six.step, 1)
        XCTAssertEqual(six.width, 340.0 / 6 - 6, accuracy: 0.001)
        // Twelve bars in 340 pt: 28 pt shares are too narrow, so every second label, 50 pt wide.
        let twelve = ChartAxisLabels.fit(width: 340, count: 12)
        XCTAssertEqual(twelve.step, 2)
        XCTAssertEqual(twelve.width, 340.0 / 12 * 2 - 6, accuracy: 0.001)
        XCTAssertGreaterThanOrEqual(twelve.width, 34)
        XCTAssertEqual(ChartAxisLabels.fit(width: 0, count: 6).step, 1)
    }

    /// A disabled settings row keeps its label over its detail: ink 2 over ink 3, a clear step
    /// on the card in both appearances.
    func testDisabledRowKeepsHierarchy() {
        XCTAssertNotEqual(SharedLook.disabledRowLabel, SharedLook.disabledRowDetail)
        for dark in [false, true] {
            let card = dark ? SharedLook.panelRaised.dark : SharedLook.panelRaised.light
            let label = dark ? SharedLook.disabledRowLabel.dark : SharedLook.disabledRowLabel.light
            let detail = dark ? SharedLook.disabledRowDetail.dark : SharedLook.disabledRowDetail.light
            XCTAssertGreaterThan(SharedLook.contrast(label, card) / SharedLook.contrast(detail, card), 1.5, dark ? "dark" : "light")
            XCTAssertGreaterThan(SharedLook.contrast(detail, card), 3)
        }
        // The dark knob of a disabled switch is dim: ink 3 at under half strength.
        XCTAssertLessThan(SharedLook.disabledSwitchKnob.dark, 0.5)
    }

    /// The section list scrolls an open entry into view with room, and leaves one already in
    /// view with room where it is.
    func testSettingsListReveal() {
        // Security & access at y 850-878 in a list showing 0-840: scrolled so 24 pt show below it.
        XCTAssertEqual(SettingsListScroll.offset(row: 850, height: 28, visibleTop: 0, visibleHeight: 840, room: 24), 62)
        // Already in view with room: stays.
        XCTAssertNil(SettingsListScroll.offset(row: 400, height: 28, visibleTop: 0, visibleHeight: 840, room: 24))
        // Wholly in view, flush to the bottom edge: stays (round 6; it scrolled on to the room).
        XCTAssertNil(SettingsListScroll.offset(row: 812, height: 28, visibleTop: 0, visibleHeight: 840, room: 24))
        // Cut by the bottom edge: scrolled so the room shows below it.
        XCTAssertEqual(SettingsListScroll.offset(row: 820, height: 28, visibleTop: 0, visibleHeight: 840, room: 24), 32)
        // Above the visible part: room above it, never past the top.
        XCTAssertEqual(SettingsListScroll.offset(row: 100, height: 28, visibleTop: 200, visibleHeight: 600, room: 24), 76)
        XCTAssertEqual(SettingsListScroll.offset(row: 10, height: 28, visibleTop: 200, visibleHeight: 600, room: 24), 0)
    }

    /// Insights segment headers keep a gap once the table scrolls.
    func testScrollingInsightHeadersKeepAGap() {
        let w = InsightTableLayout.widths(available: 408, segments: 6, label: 61.3)
        XCTAssertTrue(w.scrolls)
        XCTAssertGreaterThanOrEqual(w.segment - 61.3, InsightTableLayout.headerGap)
        XCTAssertEqual(InsightTableLayout.widths(available: 408, segments: 10, label: 300).segment, InsightTableLayout.readableSegmentMax)
    }

    /// Dragging the board's thumb moves the board in proportion, clamped to its ends; a click
    /// beside the thumb pages one container width.
    func testBoardThumbDrags() {
        let content = 2092.0, container = 1180.0, track = 1180.0
        let t = BoardScroll.thumb(offset: 0, content: content, container: container, track: track)!
        // Dragging the thumb the whole free track reaches the end.
        XCTAssertEqual(BoardScroll.offset(dragging: track - t.width, from: 0, content: content, container: container, track: track), content - container, accuracy: 0.001)
        XCTAssertEqual(BoardScroll.offset(dragging: 10_000, from: 0, content: content, container: container, track: track), content - container)
        XCTAssertEqual(BoardScroll.offset(dragging: -50, from: 0, content: content, container: container, track: track), 0)
        let half = BoardScroll.offset(dragging: (track - t.width) / 2, from: 0, content: content, container: container, track: track)
        XCTAssertEqual(half, (content - container) / 2, accuracy: 0.001)
        // Clicks beside the thumb.
        XCTAssertEqual(BoardScroll.page(clickAt: track - 10, offset: 0, content: content, container: container, track: track), content - container)
        XCTAssertEqual(BoardScroll.page(clickAt: 10, offset: 912, content: content, container: container, track: track), 0)
        XCTAssertEqual(BoardScroll.page(clickAt: t.x + 5, offset: 0, content: content, container: container, track: track), 0)
        // A board that fits has nothing to drag.
        XCTAssertEqual(BoardScroll.offset(dragging: 100, from: 0, content: 900, container: 1180, track: 1180), 0)
    }
}
