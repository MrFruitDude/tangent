import CoreGraphics
import Foundation
import Testing
@testable import TangentKit

private let screen = CGRect(x: 0, y: 0, width: 1600, height: 1000)
private let window = CGRect(x: 200, y: 100, width: 1000, height: 700)

@Suite struct PanelPlacementTests {
    private func below(_ w: CGFloat, _ h: CGFloat, _ control: CGRect, window: CGRect = window, max: CGFloat = .infinity) -> PanelPlacement.Spot {
        PanelPlacement.attached(CGSize(width: w, height: h), to: control, window: window, screen: screen, maxHeight: max)
    }

    @Test func opensUnderTheControlOnItsLeadingEdge() {
        let s = below(200, 300, CGRect(x: 300, y: 200, width: 60, height: 28))
        #expect(s == .init(frame: CGRect(x: 300, y: 232, width: 200, height: 300), scrolls: false))
    }

    @Test func aControlOnTheRightLinesUpItsTrailingEdge() {
        let s = below(240, 300, CGRect(x: 1160, y: 200, width: 28, height: 28))
        #expect(s.frame.maxX == 1188)
    }

    @Test func flipsAboveNearTheBottom() {
        let s = below(200, 300, CGRect(x: 300, y: 700, width: 60, height: 28))
        #expect(s.frame.maxY == 696)
        #expect(!s.scrolls)
    }

    @Test func leavesASmallWindowButNotTheScreen() {
        let sheet = CGRect(x: 500, y: 300, width: 300, height: 160)
        let s = below(220, 400, CGRect(x: 520, y: 400, width: 80, height: 24), window: sheet)
        #expect(s.frame == CGRect(x: 520, y: 428, width: 220, height: 400))
        #expect(screen.contains(s.frame))
    }

    @Test func aLongMenuScrolls() {
        let control = CGRect(x: 300, y: 200, width: 60, height: 28)
        #expect(below(200, 5000, control, max: 480) == .init(frame: CGRect(x: 300, y: 232, width: 200, height: 480), scrolls: true))
        let s = below(200, 5000, control)
        #expect(s.scrolls)
        #expect(s.frame.maxY <= screen.maxY && s.frame.minY == 232)
    }

    @Test func aSubmenuOpensOnTheLeftWhenTheRightIsFull() {
        let size = CGSize(width: 200, height: 100)
        let row = CGRect(x: 300, y: 300, width: 220, height: 32)
        #expect(PanelPlacement.attached(size, to: row, side: .trailing, gap: 0, window: window, screen: screen).frame.origin == CGPoint(x: 520, y: 300))
        let far = CGRect(x: 960, y: 300, width: 220, height: 32)
        #expect(PanelPlacement.attached(size, to: far, side: .trailing, gap: 0, window: window, screen: screen).frame.maxX == 960)
    }

    @Test func aSubmenuNearTheBottomSlidesUp() {
        let row = CGRect(x: 300, y: 760, width: 220, height: 32)
        let s = PanelPlacement.attached(CGSize(width: 200, height: 300), to: row, side: .trailing, window: window, screen: screen)
        #expect(s.frame.maxY == window.maxY)
    }

    @Test func aRightClickKeepsThePointerAtACorner() {
        let size = CGSize(width: 200, height: 300)
        #expect(PanelPlacement.at(CGPoint(x: 400, y: 200), size, window: window, screen: screen).frame.origin == CGPoint(x: 400, y: 200))
        let corner = PanelPlacement.at(CGPoint(x: 1150, y: 750), size, window: window, screen: screen).frame
        #expect(corner.maxX == 1150 && corner.maxY == window.maxY)
    }

    @Test func aWindowPartlyOffScreenKeepsPanelsVisible() {
        let half = CGRect(x: 1200, y: 600, width: 900, height: 700)
        let s = below(300, 350, CGRect(x: 1500, y: 640, width: 60, height: 28), window: half)
        #expect(screen.contains(s.frame))
    }
}

@Suite struct MenuKeysTests {
    @Test func arrowsWrapAndSkipRowsThatCannotBeChosen() {
        let rows = [0, 2, 5]
        #expect(MenuKeys.step(from: nil, by: 1, choosable: rows) == 0)
        #expect(MenuKeys.step(from: nil, by: -1, choosable: rows) == 5)
        #expect(MenuKeys.step(from: 0, by: 1, choosable: rows) == 2)
        #expect(MenuKeys.step(from: 5, by: 1, choosable: rows) == 0)
        #expect(MenuKeys.step(from: 0, by: -1, choosable: rows) == 5)
        #expect(MenuKeys.step(from: 0, by: 1, choosable: []) == nil)
    }

    @Test func typingFindsATitle() {
        let titles = [(row: 0, title: "Backlog"), (row: 1, title: "In Progress"), (row: 2, title: "In Review"), (row: 4, title: "Done")]
        let t = Date(timeIntervalSince1970: 100)
        var k = MenuKeys()
        #expect(k.type("i", at: t, from: nil, titles: titles) == 1)
        #expect(k.type("n", at: t + 0.1, from: 1, titles: titles) == 1)
        #expect(k.type(" ", at: t + 0.2, from: 1, titles: titles) == 1)
        #expect(k.type("r", at: t + 0.3, from: 1, titles: titles) == 2)
        #expect(k.type("d", at: t + 2, from: 2, titles: titles) == 4)
        #expect(k.type("x", at: t + 4, from: 4, titles: titles) == nil)
    }

    @Test func repeatingALetterStepsThroughItsRows() {
        let titles = [(row: 0, title: "Ada"), (row: 1, title: "Alan"), (row: 2, title: "Grace")]
        let t = Date(timeIntervalSince1970: 100)
        var k = MenuKeys()
        #expect(k.type("a", at: t, from: nil, titles: titles) == 0)
        #expect(k.type("a", at: t + 0.1, from: 0, titles: titles) == 1)
        #expect(k.type("a", at: t + 0.2, from: 1, titles: titles) == 0)
    }
}

@Suite struct MenuWordingTests {
    @Test func theSameCommandGetsTheSameIcon() {
        #expect(MenuWording.glyph("Rename…") == "square-pen")
        #expect(MenuWording.glyph("Rename section…") == "square-pen")
        #expect(MenuWording.glyph("Copy link") == "link")
        #expect(MenuWording.glyph("Copy team key") == "copy")
        #expect(MenuWording.glyph("Newfoundland") == nil)
        #expect(MenuWording.glyph("In Review") == nil)
    }

    @Test func aValueToPickIsNotACommand() {
        #expect(MenuWording.glyph("Priority", amongValues: true) == nil)
        #expect(MenuWording.glyph("Open", amongValues: true) == nil)
        #expect(MenuWording.glyph("Copy link", amongValues: true) == "link")
        #expect(MenuWording.glyph("New label…", amongValues: true) == "plus")
    }

    @Test func everyIconIsInTheCatalog() throws {
        let icons = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appending(path: "../../../Shared/Resources/Icons.xcassets").standardized
        for title in ["Delete", "Remove", "Copy", "New", "Rename", "Archive", "Restore", "Export", "Refresh", "Open", "Move to", "Pin", "Subscribe",
                      "Leave", "Send to", "Settings", "Customize sidebar", "Integrations", "Switch workspace", "Move up", "New folder", "Remind me",
                      "Snooze", "Description history", "Status", "Priority", "Labels", "Teams", "Projects", "Cycles", "Views", "Triage", "Health",
                      "Mark all as read", "Visibility", "Badge", "Add to favorites", "Insert variable", "Target date"] {
            let glyph = try #require(MenuWording.glyph(title), "\(title)")
            #expect(FileManager.default.fileExists(atPath: icons.appending(path: "lucide.\(glyph).imageset").path), "\(glyph)")
        }
    }

    @Test func onlyLosingWorkIsDestructive() {
        #expect(MenuWording.isDestructive("Delete…"))
        #expect(MenuWording.isDestructive("Discard all drafts"))
        #expect(!MenuWording.isDestructive("Remove from favorites"))
        #expect(!MenuWording.isDestructive("Deleted issues"))
    }
}
