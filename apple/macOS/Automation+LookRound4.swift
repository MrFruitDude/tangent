#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Readouts for the desktop look pass round 4.
/// Points are window points from the top left, as `selfshot` captures measure them. Pointer
/// events are in-app NSEvents posted to the app's own window: the real cursor never moves and
/// the app is never activated.
///
///     r4 tokens               the round face colours and the panel as drawn now (theme and
///                             appearance applied), to prove the face follows the theme
///     r4 settings-list        the section list: the open entry's frame, the list's visible part
///                             and the room above and below the entry
///     r4 thumb                the board's scroll thumb: the track, the thumb and the offset
///     r4 thumb-drag <dx>      drags the thumb dx points along the track, in ten steps, through
///                             the thumb's own drag handler (SwiftUI's gesture takes no in-app
///                             events while the window isn't key)
///     r4 thumb-click <x>      a click on the track x points from its start, through the
///                             track's own click handler
extension Automation {
    func lookRound4Verb(_ command: String, _ arg: String) async -> String? {
        guard command == "r4" else { return nil }
        let words = arg.split(separator: " ").map(String.init)
        guard let verb = words.first else { return "error usage: r4 tokens|settings-list|thumb|thumb-drag|thumb-click" }
        switch verb {
        case "tokens":
            let window = Self.mainWindow
            func hex(_ c: PlatformColor) -> String {
                var out = "?"
                let resolve = { if let rgb = c.usingColorSpace(.sRGB) { out = String(format: "#%02X%02X%02X", Int(rgb.redComponent * 255 + 0.5), Int(rgb.greenComponent * 255 + 0.5), Int(rgb.blueComponent * 255 + 0.5)) } }
                if let window { window.effectiveAppearance.performAsCurrentDrawingAppearance(resolve) } else { resolve() }
                return out
            }
            let appearance = window?.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? "dark" : "light"
            return "theme=\(app.workspace.mySettings.theme) appearance=\(appearance) panel=\(hex(Tokens.panel)) faceFill=\(hex(Tokens.roundFaceFill)) faceBorder=\(hex(Tokens.roundFaceBorder)) faceOn=\(hex(Tokens.roundFaceOn))"
        case "settings-list":
            guard case .settings(let page) = app.destination else { return "error open Settings first" }
            guard let f = SettingsListFrames.latest, let row = f.rows[SettingsSectionList.rowId(page)] else { return "error no section list" }
            let v = f.visible
            return String(format: "page=%@ entry=y%.0f-%.0f visible=y%.0f-%.0f room_above=%.0f room_below=%.0f scrolled=%.0f",
                          "\(page)", row.minY, row.maxY, v.minY, v.maxY, row.minY - v.minY, v.maxY - row.maxY, v.minY)
        case "thumb":
            guard let read = ScrollThumbProbe.thumb else { return "error no board thumb on screen" }
            let (t, offset) = read()
            let track = ScrollThumbProbe.track
            guard let t else { return String(format: "track=x%.0f-%.0f thumb=none offset=%.0f", track.minX, track.maxX, offset) }
            return String(format: "track=x%.0f-%.0f y%.0f thumb=x%.0f-%.0f offset=%.0f", track.minX, track.maxX, track.midY,
                          track.minX + t.x, track.minX + t.x + t.width, offset)
        case "thumb-drag", "thumb-click":
            guard words.count == 2, let n = Double(words[1]) else { return "error usage: r4 \(verb) <points>" }
            guard let read = ScrollThumbProbe.thumb else { return "error no board thumb on screen" }
            let (thumb, before) = read()
            guard thumb != nil else { return "error the board fits; no thumb" }
            // The thumb's own drag and click handlers, in the steps a pointer would give them.
            if verb == "thumb-click" {
                ScrollThumbProbe.click?(n)
            } else {
                for i in 1...10 {
                    ScrollThumbProbe.drag?(n * Double(i) / 10, i == 10)
                    try? await Task.sleep(for: .milliseconds(30))
                }
            }
            try? await Task.sleep(for: .milliseconds(400))
            let after = (ScrollThumbProbe.thumb ?? read)()
            return String(format: "before=%.0f after=%.0f active=%@", before, after.offset, NSApp.isActive ? "true" : "false")
        default:
            return "error usage: r4 tokens|settings-list|thumb|thumb-drag|thumb-click"
        }
    }
}
#endif
