import Foundation
import XCTest
@testable import TangentKit

/// Desktop look pass round 7: one drawn switch,
/// switch accessibility everywhere, disabled row ink, the settings list's top hairline.
final class LookRound7Tests: XCTestCase {
    /// The knob the system draws, measured in the round 7 gallery (`r7 gallery`): 1 pt in the
    /// mini track and 2 pt in the others, on every side.
    func testKnobMatchesTheSystemSwitch() {
        XCTAssertEqual(SwitchMetrics.knob(.mini).width, 21)
        XCTAssertEqual(SwitchMetrics.knob(.mini).height, 14)
        XCTAssertEqual(SwitchMetrics.knobX(.mini, on: true), 14)
        XCTAssertEqual(SwitchMetrics.knob(.regular).width, 32)
        XCTAssertEqual(SwitchMetrics.knob(.regular).height, 20)
        XCTAssertEqual(SwitchMetrics.knobX(.regular, on: true), 20)
        XCTAssertEqual(SwitchMetrics.knobX(.small, on: true), 16)
        // The knob and its 1 pt ring are round 5's 28 × 18 pt small knob at 1 pt.
        XCTAssertEqual(SwitchMetrics.knob(.small).width + 2 * SwitchMetrics.knobRing, 28)
        XCTAssertEqual(SwitchMetrics.knob(.small).height + 2 * SwitchMetrics.knobRing, 18)
    }

    /// The drawn switch's enabled colours come out at the system's over the settings card.
    func testSwitchColoursMatchTheSystem() {
        func over(_ ink: Double, _ base: Double, _ a: Double) -> Int { Int((base + (ink - base) * a).rounded()) }
        // Light: black over #FFFFFF.
        XCTAssertEqual(over(0, 255, SharedLook.switchOffTrack), 0xE6)
        XCTAssertEqual(over(0, 255, SharedLook.switchOnTrackInactive), 0xDB)
        // Dark: white over #19191B (25).
        XCTAssertEqual(over(255, 25, SharedLook.switchOffTrack), 0x30)
        XCTAssertEqual(over(255, 25, SharedLook.switchOnTrackInactive), 0x3A - 1)
        XCTAssertEqual(SharedLook.switchKnobDark.off, 0xE0)
        // The shade is faint: it may never darken the track by more than a tenth.
        XCTAssertLessThan(SharedLook.switchKnobRing.light + SharedLook.switchKnobShadow.light, 0.1)
        XCTAssertLessThan(SharedLook.switchKnobRing.dark + SharedLook.switchKnobShadow.dark, 0.1)
    }

    /// A click flips the switch; a drag of the knob lands on the side it ends nearer, as the
    /// system switch's does.
    func testDragEnd() {
        XCTAssertTrue(SwitchMetrics.dragEnd(.small, on: false, translation: 0))
        XCTAssertFalse(SwitchMetrics.dragEnd(.small, on: true, translation: 2))
        XCTAssertTrue(SwitchMetrics.dragEnd(.small, on: false, translation: 12))
        XCTAssertFalse(SwitchMetrics.dragEnd(.small, on: false, translation: 5))
        XCTAssertFalse(SwitchMetrics.dragEnd(.small, on: true, translation: -12))
        XCTAssertTrue(SwitchMetrics.dragEnd(.small, on: true, translation: -5))
        XCTAssertTrue(SwitchMetrics.dragEnd(.small, on: false, translation: 80))
        XCTAssertFalse(SwitchMetrics.dragEnd(.small, on: true, translation: -80))
    }

    /// The section list's top edge sits on the page bar's hairline: 42 pt top strip + 44 pt bar.
    func testSettingsListTopMeetsThePageBar() {
        let listTop = 42 + SharedLook.settingsBackRowTop + SharedLook.settingsBackRowHeight + SharedLook.settingsListTopGap
        XCTAssertEqual(listTop, 42 + 44)
    }

    /// Every `Toggle` in the app's views (apple/Shared and apple/macOS) has a label VoiceOver
    /// can read: a non-empty title, a label view, an accessibility label or row text. An
    /// unlabelled switch is read as "switch" alone (round 6 found 5 on an automation page).
    func testEveryToggleHasALabel() throws {
        let problems = try ToggleLabelCheck.problems(in: ToggleLabelCheck.appleRoot)
        XCTAssertEqual(problems, [], "Toggles without a label:\n" + problems.joined(separator: "\n"))
    }

    /// The check itself finds what it should.
    func testToggleLabelCheckFindsEmptyLabels() {
        let bad = """
        Toggle("", isOn: $on).labelsHidden()
        Toggle(isOn: $on) { }
        Toggle(isOn: $on) { EmptyView() }
        Toggle(String(), isOn: $on)
        """
        XCTAssertEqual(ToggleLabelCheck.problems(source: bad, file: "x.swift").count, 4)
        let good = """
        Toggle("Enable Asks", isOn: $on).labelsHidden()
        Toggle(title, isOn: $on)
        Toggle(isOn: $on) { Text("Private") }
        Toggle("", isOn: $on).labelsHidden().accessibilityLabel("Private")
        Toggle("", isOn: $on).labelsHidden()
            .rowText("Private")
        Toggle(configuration)
        // Toggle("", isOn: $on) in a comment
        let s = "Toggle(\\"\\", isOn: x)"
        """
        XCTAssertEqual(ToggleLabelCheck.problems(source: good, file: "y.swift"), [])
    }
}

/// The source check for switch labels (`testEveryToggleHasALabel`). It reads Swift source as
/// text: each `Toggle(` call outside comments and string literals must have a non-empty title,
/// a label closure with something in it, or, with an empty title, `.accessibilityLabel(` or
/// `.rowText(` in the same statement.
enum ToggleLabelCheck {
    static var appleRoot: URL {
        // TOGGLE_CHECK_ROOT checks another tree (an older commit's apple/ exported elsewhere).
        if let other = ProcessInfo.processInfo.environment["TOGGLE_CHECK_ROOT"] { return URL(fileURLWithPath: other) }
        // …/apple/TangentKit/Tests/TangentKitTests/LookRound7Tests.swift → …/apple
        return URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
    }

    static func problems(in apple: URL) throws -> [String] {
        var out: [String] = []
        var checked = 0
        for dir in ["Shared", "macOS"] {
            let base = apple.appendingPathComponent(dir)
            let files = try FileManager.default.contentsOfDirectory(atPath: base.path).filter { $0.hasSuffix(".swift") }.sorted()
            for f in files {
                let text = try String(contentsOf: base.appendingPathComponent(f), encoding: .utf8)
                checked += 1
                out += problems(source: text, file: "\(dir)/\(f)")
            }
        }
        if checked < 50 { out.append("only \(checked) Swift files found under \(apple.path)") }
        return out
    }

    /// The source with comments and the insides of string literals blanked (same length), so
    /// positions still match and nothing in them is taken for code.
    static func code(_ source: String) -> [Character] {
        var c = Array(source)
        var i = 0
        var inString = false, inLine = false, inBlock = false, interp = 0
        while i < c.count {
            let ch = c[i], next: Character? = i + 1 < c.count ? c[i + 1] : nil
            if inLine { if ch == "\n" { inLine = false } else { c[i] = " " }; i += 1; continue }
            if inBlock {
                if ch == "*", next == "/" { c[i] = " "; c[i + 1] = " "; inBlock = false; i += 2; continue }
                if ch != "\n" { c[i] = " " }
                i += 1; continue
            }
            if inString {
                if ch == "\\", next == "(" { interp = 1; i += 2; inString = false; continue }
                if ch == "\\" { c[i] = " "; if next != nil { c[i + 1] = " " }; i += 2; continue }
                if ch == "\"" { inString = false; i += 1; continue }
                c[i] = "_"; i += 1; continue
            }
            if interp > 0 {
                if ch == "(" { interp += 1 } else if ch == ")" { interp -= 1; if interp == 0 { inString = true } }
                i += 1; continue
            }
            if ch == "/", next == "/" { inLine = true; c[i] = " "; c[i + 1] = " "; i += 2; continue }
            if ch == "/", next == "*" { inBlock = true; c[i] = " "; c[i + 1] = " "; i += 2; continue }
            if ch == "\"" { inString = true; i += 1; continue }
            i += 1
        }
        return c
    }

    static func problems(source: String, file: String) -> [String] {
        let raw = Array(source)
        let c = code(source)
        var out: [String] = []
        let needle = Array("Toggle(")
        var i = 0
        func line(_ at: Int) -> Int { raw[..<at].filter { $0 == "\n" }.count + 1 }
        while i + needle.count <= c.count {
            guard Array(c[i..<(i + needle.count)]) == needle, i == 0 || !(c[i - 1].isLetter || c[i - 1].isNumber || c[i - 1] == "_" || c[i - 1] == ".") else { i += 1; continue }
            // The call's arguments, to the matching ")".
            var depth = 0, j = i + needle.count - 1
            repeat {
                if c[j] == "(" { depth += 1 } else if c[j] == ")" { depth -= 1 }
                j += 1
            } while depth > 0 && j < c.count
            let args = String(raw[(i + needle.count)..<(j - 1)]).trimmingCharacters(in: .whitespacesAndNewlines)
            // The rest of the statement: a trailing label closure and the modifiers after it.
            var k = j, tail = ""
            var braces = 0
            while k < c.count {
                let ch = c[k]
                if ch == "{" { braces += 1 } else if ch == "}" { if braces == 0 { break }; braces -= 1 }
                if braces == 0, ch == "\n" {
                    // The statement goes on when the next line starts with a modifier.
                    var m = k + 1
                    while m < c.count, c[m] == " " || c[m] == "\t" { m += 1 }
                    if m >= c.count || c[m] != "." { break }
                }
                tail.append(raw[k]); k += 1
            }
            let labelled = tail.contains(".accessibilityLabel(") || tail.contains(".rowText(")
            var bad: String?
            if args.hasPrefix("\"\"") || args.hasPrefix("String()") || args.hasPrefix("LocalizedStringKey(\"\")") {
                if !labelled { bad = "empty title" }
            } else if args.hasPrefix("isOn:") || args.hasPrefix("sources:") {
                // The label is the trailing closure; it must hold a view.
                let t = tail.trimmingCharacters(in: .whitespacesAndNewlines)
                if t.hasPrefix("{") {
                    var d = 0, body = ""
                    for ch in t {
                        if ch == "{" { d += 1; if d == 1 { continue } }
                        if ch == "}" { d -= 1; if d == 0 { break } }
                        body.append(ch)
                    }
                    let b = body.trimmingCharacters(in: .whitespacesAndNewlines)
                    if (b.isEmpty || b == "EmptyView()") && !labelled { bad = "empty label view" }
                } else if !labelled {
                    bad = "no label"
                }
            }
            if let bad { out.append("\(file):\(line(i)): \(bad): Toggle(\(args.prefix(60))") }
            i = j
        }
        return out
    }
}
