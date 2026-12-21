import XCTest
@testable import TangentKit

/// Desktop look pass round 3.
final class LookRound3Tests: XCTestCase {
    /// Dark ink 2 is raised toward the reference's #D0D6E0: body text keeps a clear step above
    /// ink 3 on every dark surface, and stays below ink 1.
    func testDarkInkTwoStepsClearOfInkThree() {
        let surfaces = [SharedLook.panel.dark, SharedLook.panelRaised.dark, SharedLook.groupBand.dark, SharedLook.subgroupBand.dark]
        for s in surfaces {
            let two = SharedLook.contrast(SharedLook.text2.dark, s)
            let three = SharedLook.contrast(SharedLook.text3.dark, s)
            XCTAssertGreaterThan(two, 10, "ink 2 on #\(String(s, radix: 16))")
            XCTAssertGreaterThan(two / three, 1.8, "ink 2 over ink 3 on #\(String(s, radix: 16))")
            XCTAssertLessThan(two, SharedLook.contrast(SharedLook.text.dark, s))
        }
        // Ink 2 against ink 3 itself: a visible step (round 2 left about 1.2:1).
        XCTAssertGreaterThan(SharedLook.contrast(SharedLook.text2.dark, SharedLook.text3.dark), 1.8)
    }

    /// The round control face shows on the dark panel and band (it used to be 1.1:1).
    func testRoundFaceShowsInDark() {
        XCTAssertGreaterThan(SharedLook.contrast(SharedLook.roundFaceBorder.dark, SharedLook.panel.dark), 1.5)
        XCTAssertGreaterThan(SharedLook.contrast(SharedLook.roundFaceFill.dark, SharedLook.panel.dark), 1.15)
        XCTAssertNotEqual(SharedLook.roundFaceFill.dark, SharedLook.panelRaised.dark)
    }

    /// Once the Insights table scrolls anyway, segment headers get their own width.
    func testScrollingInsightTableKeepsHeadersReadable() {
        let w = InsightTableLayout.widths(available: 408, segments: 6, label: 61.3)
        XCTAssertTrue(w.scrolls)
        // As wide as the header and the round 4 header gap (`LookRound4Tests`).
        XCTAssertEqual(w.segment, (61.3 + InsightTableLayout.headerGap).rounded(.up))
        // Never narrower than 44, never wider than the cap.
        XCTAssertEqual(InsightTableLayout.widths(available: 408, segments: 10, label: 20).segment, 44)
        XCTAssertEqual(InsightTableLayout.widths(available: 408, segments: 10, label: 300).segment, InsightTableLayout.readableSegmentMax)
        // Fitting tables are unchanged by the header width.
        XCTAssertEqual(InsightTableLayout.widths(available: 408, segments: 4, label: 90), InsightTableLayout.widths(available: 408, segments: 4))
    }

    func testBoardScrollThumb() {
        XCTAssertNil(BoardScroll.thumb(offset: 0, content: 900, container: 1180, track: 1180))
        let start = BoardScroll.thumb(offset: 0, content: 2092, container: 1180, track: 1180)!
        XCTAssertEqual(start.x, 0)
        XCTAssertEqual(start.width, 1180 * 1180 / 2092, accuracy: 0.001)
        let end = BoardScroll.thumb(offset: 912, content: 2092, container: 1180, track: 1180)!
        XCTAssertEqual(end.x + end.width, 1180, accuracy: 0.001)
        // A very wide board keeps a thumb that can be seen.
        XCTAssertEqual(BoardScroll.thumb(offset: 0, content: 100_000, container: 400, track: 400)!.width, 32)
    }

    /// Two tiles per row down to about a 780 pt page; three only on a very wide one.
    func testDashboardColumns() {
        XCTAssertEqual(DashboardGrid.columns(pageWidth: 780), 2)
        XCTAssertEqual(DashboardGrid.columns(pageWidth: 1180), 2)
        XCTAssertEqual(DashboardGrid.columns(pageWidth: 700), 1)
        XCTAssertEqual(DashboardGrid.columns(pageWidth: 1800), 3)
    }

    /// A single blank line between blocks takes a small gap; runs, code and the line being
    /// written keep full lines.
    func testBlankLinesBetweenBlocksCollapse() {
        let text = "Intro.\n\n- One\n- Two\n\n> Quote\n\nAfter."
        let ns = text as NSString
        let gaps = MarkdownBlocks.blockGapLines(in: text)
        XCTAssertEqual(gaps.map { ns.substring(with: $0) }, ["\n", "\n", "\n"])
        XCTAssertEqual(gaps.first?.location, 7)
        // Two blank lines in a row: both stay.
        XCTAssertTrue(MarkdownBlocks.blockGapLines(in: "A\n\n\nB").isEmpty)
        // Inside a fence: kept.
        XCTAssertTrue(MarkdownBlocks.blockGapLines(in: "```\na\n\nb\n```").isEmpty)
        // The caret on the blank line: kept full height.
        XCTAssertTrue(MarkdownBlocks.blockGapLines(in: "A\n\nB", revealing: NSRange(location: 2, length: 0)).isEmpty)
        XCTAssertEqual(MarkdownBlocks.blockGapLines(in: "A\n\nB", revealing: NSRange(location: 0, length: 2)).count, 1)
        XCTAssertEqual(MarkdownBlocks.blockGapLines(in: "A\n\nB", revealing: NSRange(location: 3, length: 1)).count, 1)
    }

    /// Emptying a release's Version and pressing Return clears it; fields that don't clear keep
    /// their value; an unchanged or re-typed shown value saves nothing.
    func testChipFieldSave() {
        XCTAssertEqual(ChipFieldSave.commit(draft: "  ", value: "1.4.0", shown: "1.4.0", clears: true), "")
        XCTAssertNil(ChipFieldSave.commit(draft: "", value: "1.4.0", shown: "1.4.0", clears: false))
        XCTAssertNil(ChipFieldSave.commit(draft: "", value: "", shown: "", clears: true))
        XCTAssertEqual(ChipFieldSave.commit(draft: "1.5.0 ", value: "1.4.0", shown: "1.4.0", clears: true), "1.5.0")
        XCTAssertNil(ChipFieldSave.commit(draft: "$240K", value: "240000", shown: "$240K", clears: true))
    }
}
