#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Look-and-interaction pass round 2, the shared look.
///
///     look-shared sidebar      which list the window's left column shows: "settings" (the settings
///                              section list, while Settings is open) or "app"
///     look-shared back         clicks "Back to workspace" in the settings section list with an in-app
///                              pointer event (never the real cursor); prints where it went
///     look-shared hairline     the hairline width and the displays' least backing scale
extension Automation {
    func lookSharedVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "look-shared" else { return nil }
        switch arg {
        case "sidebar":
            if case .settings = app.destination { return "settings" }
            return "app"
        case "back":
            let key = "settings|back"
            guard let marker = PointTargetView.Marker.live.object(forKey: key as NSString), marker.key == key, let window = marker.window else {
                return "error open Settings first (no Back to workspace)"
            }
            let spot = marker.convert(NSPoint(x: marker.bounds.midX, y: marker.bounds.midY), to: nil)
            InAppPointer.driving = true
            defer { InAppPointer.driving = false }
            InAppDrag.post(.leftMouseDown, spot, window)
            try? await Task.sleep(for: .milliseconds(60))
            InAppDrag.post(.leftMouseUp, spot, window)
            try? await Task.sleep(for: .milliseconds(500))
            if case .settings = app.destination { return "still settings" }
            return "ok \(app.destination.place.place)"
        case "hairline":
            return "hairline=\(Tokens.hairline) scale=\(DisplayScale.least)"
        default:
            return "error usage: look-shared sidebar|back|hairline"
        }
    }
}
#endif
