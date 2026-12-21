import XCTest
@testable import TangentKit

/// Desktop look pass, area "work".
final class LookWorkTests: XCTestCase {
    /// An image description opened 61 pt low: the editor had grown itself from 376 to 437 pt in
    /// an unflipped 437 pt host and kept origin -61. Pinned, its top is the host's top.
    func testHostedEditorTopStaysOnTheHostsTop() {
        // As tall as the host: origin 0, no offset.
        XCTAssertEqual(HostedEditorFrame.originY(hostHeight: 437, height: 437, flipped: false), 0)
        // Grown past the host (before SwiftUI measures again): it overflows at the bottom, not the top.
        XCTAssertEqual(HostedEditorFrame.originY(hostHeight: 376, height: 437, flipped: false), -61)
        // Shorter than the host: it hangs from the top.
        XCTAssertEqual(HostedEditorFrame.originY(hostHeight: 437, height: 376, flipped: false), 61)
        // A flipped host measures from the top already.
        XCTAssertEqual(HostedEditorFrame.originY(hostHeight: 437, height: 500, flipped: true), 0)
        // Repeated growth and focus reveals never add up: the answer only depends on the two heights.
        var origin = 0.0
        for (host, editor) in [(376.0, 437.0), (437.0, 437.0), (437.0, 498.0), (498.0, 498.0), (437.0, 437.0)] {
            origin = HostedEditorFrame.originY(hostHeight: host, height: editor, flipped: false)
        }
        XCTAssertEqual(origin, 0)
    }

    /// List rows and board cards share one menu: properties first, each with the key that does
    /// the same, moves and destructive entries only where the issues may be restructured.
    func testIssueContextMenuOrderKeysAndScope() {
        let one = IssueContextMenu.entries(count: 1, mayRestructure: true, allSubscribed: false)
        XCTAssertEqual(one.prefix(4).compactMap { $0?.action }, [.status, .assignee, .priority, .labels])
        XCTAssertEqual(one.prefix(4).compactMap { $0?.shortcut }, ["S", "A", "P", "L"])
        let byAction = Dictionary(uniqueKeysWithValues: one.compactMap { $0 }.map { ($0.action, $0) })
        XCTAssertEqual(byAction[.project]?.shortcut, "⇧P")
        XCTAssertEqual(byAction[.dueDate]?.shortcut, "⇧D")
        XCTAssertEqual(byAction[.copyID]?.shortcut, "⌘.")
        XCTAssertEqual(byAction[.subscribe]?.title, "Subscribe")
        XCTAssertEqual(one.compactMap { $0 }.last?.action, .delete)
        // Never two separators in a row, never one at either end.
        for (a, b) in zip(one, one.dropFirst()) { XCTAssertFalse(a == nil && b == nil) }
        XCTAssertNotNil(one.first ?? nil)
        XCTAssertNotNil(one.last ?? nil)

        let shared = IssueContextMenu.entries(count: 2, mayRestructure: false, allSubscribed: true)
        let actions = Set(shared.compactMap { $0?.action })
        XCTAssertFalse(actions.contains(.project) || actions.contains(.moveTeam) || actions.contains(.archive) || actions.contains(.delete) || actions.contains(.parent))
        XCTAssertFalse(actions.contains(.copyID), "copying is for one issue")
        XCTAssertEqual(shared.compactMap { $0 }.first { $0.action == .subscribe }?.title, "Unsubscribe")
        XCTAssertNotNil(shared.last ?? nil)
        XCTAssertEqual(IssueContextMenu.entries(count: 3, mayRestructure: true, allSubscribed: false).compactMap { $0 }.last?.title, "Delete 3 issues")
    }

    func testKeyLabelsBecomeKeyEquivalents() {
        XCTAssertEqual(IssueContextMenu.keyEquivalent("S"), .init(key: "s", command: false, shift: false, option: false))
        XCTAssertEqual(IssueContextMenu.keyEquivalent("⇧P"), .init(key: "p", command: false, shift: true, option: false))
        XCTAssertEqual(IssueContextMenu.keyEquivalent("⌘⇧."), .init(key: ".", command: true, shift: true, option: false))
        XCTAssertNil(IssueContextMenu.keyEquivalent("G I"))
    }

    /// "Group by sla status" read wrong in the command menu.
    func testTitlesInsideSentencesKeepAcronyms() {
        XCTAssertEqual(MenuText.inSentence("SLA status"), "SLA status")
        XCTAssertEqual(MenuText.inSentence("Due date"), "due date")
        XCTAssertEqual(MenuText.inSentence("Status"), "status")
        XCTAssertEqual(MenuText.inSentence("A"), "a")
        XCTAssertEqual("Group by \(MenuText.inSentence(IssueGrouping.sla.title))", "Group by SLA status")
    }
}
