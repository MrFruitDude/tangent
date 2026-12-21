import Foundation

/// Where a Markdown editor sits inside the view SwiftUI hosts it in (macOS).
///
/// The editor is a vertically resizable text view: when its text, media or a caret reveal
/// lays out taller or shorter before SwiftUI measures it again, it resizes itself. In an
/// unflipped host, AppKit keeps the view's top edge by moving its origin, and SwiftUI later
/// resets only the size, so the offset stayed and added up: an issue description holding an
/// image opened about 61 pt below its place, over the reaction row, and dropped another 61 pt
/// each time it took focus. The editor's top edge always belongs on the host's top edge.
public enum HostedEditorFrame {
    /// The editor's frame origin y for a host of `hostHeight` and an editor of `height`:
    /// 0 in a flipped host; in an unflipped one, the host's height less the editor's, so the
    /// tops line up whether the editor is shorter, as tall, or (until SwiftUI catches up)
    /// taller than its host.
    public static func originY(hostHeight: Double, height: Double, flipped: Bool) -> Double {
        flipped ? 0 : hostHeight - height
    }
}
