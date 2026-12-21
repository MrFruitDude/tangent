import XCTest
@testable import TangentKit

/// Desktop look pass round 2, area "local".
final class LookLocalTests: XCTestCase {
    /// APP-2 opened by link while Tangent Core › Triage was open: the sidebar moves to Apple Apps.
    func testIssueOpenedByLinkLandsInItsTeam() {
        XCTAssertEqual(IssueLinkLanding.landing(current: .triage("TNG"), issueTeamId: "APP", inTriage: false), .team("APP"))
        XCTAssertEqual(IssueLinkLanding.landing(current: .other, issueTeamId: "APP", inTriage: true), .triage("APP"))
        // Already where it lives: the list stays.
        XCTAssertNil(IssueLinkLanding.landing(current: .team("APP"), issueTeamId: "APP", inTriage: false))
        XCTAssertNil(IssueLinkLanding.landing(current: .triage("APP"), issueTeamId: "APP", inTriage: true))
        // Its team's issues while it waits in triage: its triage queue.
        XCTAssertEqual(IssueLinkLanding.landing(current: .team("APP"), issueTeamId: "APP", inTriage: true), .triage("APP"))
    }

    /// Four priority segments and the Total fit a 408 pt card; many segments scroll.
    func testInsightTableFitsItsCard() {
        let four = InsightTableLayout.widths(available: 408, segments: 4)
        XCTAssertFalse(four.scrolls)
        let used = four.slice + 4 * four.segment + four.total + InsightTableLayout.pad * 6
        XCTAssertEqual(used, 408, accuracy: 0.001)
        XCTAssertGreaterThanOrEqual(four.segment, 44)
        XCTAssertGreaterThanOrEqual(four.slice, 96)
        // Two segments: roomy columns, the slice column takes the rest.
        let two = InsightTableLayout.widths(available: 408, segments: 2)
        XCTAssertEqual(two.segment, 68)
        XCTAssertEqual(two.total, 72)
        XCTAssertGreaterThan(two.slice, 128)
        // Ten labels: too many to fit, the table scrolls sideways.
        XCTAssertTrue(InsightTableLayout.widths(available: 408, segments: 10).scrolls)
    }

    func testBoardScrollEdgesAndSteps() {
        // 7 columns of 296 pt (2092 pt with padding) in a 1180 pt window.
        let h = BoardScroll.hidden(offset: 0, content: 2092, container: 1180)
        XCTAssertFalse(h.leading); XCTAssertTrue(h.trailing)
        let end = BoardScroll.hidden(offset: 912, content: 2092, container: 1180)
        XCTAssertTrue(end.leading); XCTAssertFalse(end.trailing)
        XCTAssertEqual(BoardScroll.step(offset: 0, content: 2092, container: 1180, column: 296, forward: true), 296)
        XCTAssertEqual(BoardScroll.step(offset: 800, content: 2092, container: 1180, column: 296, forward: true), 912)
        XCTAssertEqual(BoardScroll.step(offset: 100, content: 2092, container: 1180, column: 296, forward: false), 0)
    }

    /// "Sync engine v◇": a pinned label ends before the diamond, or moves past one it starts at.
    func testTimelineLabelClearsMilestoneDiamonds() {
        // No diamond in the way: unchanged.
        let free = TimelineScale.labelRoom(start: 0, width: 110, diamonds: [300])
        XCTAssertEqual(free.start, 0); XCTAssertEqual(free.width, 110); XCTAssertFalse(free.truncated)
        // A diamond at 100 inside a 110 pt label: the label ends before it.
        let cut = TimelineScale.labelRoom(start: 0, width: 110, diamonds: [100])
        XCTAssertEqual(cut.start, 0); XCTAssertEqual(cut.width, 87.5, accuracy: 0.001); XCTAssertTrue(cut.truncated)
        // A diamond right at the label's start: the label starts after it.
        let after = TimelineScale.labelRoom(start: 0, width: 110, diamonds: [10])
        XCTAssertEqual(after.start, 22.5, accuracy: 0.001); XCTAssertFalse(after.truncated)
        // Diamonds behind the label (a pinned label shifted right) are ignored.
        XCTAssertEqual(TimelineScale.labelRoom(start: 200, width: 110, diamonds: [20, 150]).start, 200)
    }

    func testCompactNumbersParse() {
        XCTAssertEqual(Workspace.parseCompactNumber("$240K"), 240_000)
        XCTAssertEqual(Workspace.parseCompactNumber("1.2m"), 1_200_000)
        XCTAssertEqual(Workspace.parseCompactNumber("1,200"), 1_200)
        XCTAssertEqual(Workspace.parseCompactNumber("240000"), 240_000)
        XCTAssertNil(Workspace.parseCompactNumber(""))
        XCTAssertNil(Workspace.parseCompactNumber("lots"))
        // What the chip shows parses back to the same number.
        XCTAssertEqual(Workspace.parseCompactNumber("$" + Workspace.compactNumber(240_000)), 240_000)
    }

    /// On Settings › AI the route note doesn't send people to the page they are on.
    func testRouteNoteOnTheAIPage() {
        XCTAssertEqual(AIRules.routeNoteOnAIPage("No AI provider is connected. An admin can connect one in Settings › AI."),
                       "No AI provider is connected. Connect one under Providers below.")
        XCTAssertEqual(AIRules.routeNoteOnAIPage("No connection serves Claude. Connect one in Settings › AI."),
                       "No connection serves Claude. Connect one under Providers below.")
        XCTAssertEqual(AIRules.routeNoteOnAIPage("GPT is switched off in Settings › AI."), "GPT is switched off.")
        XCTAssertEqual(AIRules.routeNoteOnAIPage("Claude through your connection"), "Claude through your connection")
    }
}
