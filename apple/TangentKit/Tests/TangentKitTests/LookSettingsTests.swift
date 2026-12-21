import XCTest
@testable import TangentKit

/// The look pass for Settings.
final class LookSettingsTests: XCTestCase {
    func testAxisLabelsKeepEveryLabelWhenTheyFit() {
        XCTAssertEqual(ChartAxisLabels.thinned(["a", "b", "c"], max: 8), ["a", "b", "c"])
        XCTAssertEqual(ChartAxisLabels.thinned([String](), max: 8), [])
    }

    func testThirtyDailyLabelsThinToAtMostEight() {
        let days = (1...30).map { "Nov \($0)" }
        let shown = ChartAxisLabels.thinned(days, max: 8)
        XCTAssertLessThanOrEqual(shown.count, 8)
        XCTAssertEqual(shown.first, "Nov 1")
        XCTAssertEqual(shown, ["Nov 1", "Nov 5", "Nov 9", "Nov 13", "Nov 17", "Nov 21", "Nov 25", "Nov 29"])
    }

    func testThinningNeverDropsEverything() {
        XCTAssertEqual(ChartAxisLabels.thinned(Array(0..<100), max: 1), [0])
        XCTAssertEqual(ChartAxisLabels.thinned(Array(0..<5), max: 0), Array(0..<5))
    }

    func testFittingLabels() {
        XCTAssertEqual(ChartAxisLabels.fitting(width: 600, labelWidth: 56), 10)
        XCTAssertEqual(ChartAxisLabels.fitting(width: 20, labelWidth: 56), 1)
        XCTAssertEqual(ChartAxisLabels.fitting(width: 600, labelWidth: 0), 1)
    }
}
