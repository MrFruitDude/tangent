import SwiftUI

/// Marks where a SwiftUI control sits in its window, so the DEBUG in-app pointer (the
/// `pdrag` and `pclick` automation verbs, `macOS/Automation+PointerDrag.swift`) can press it
/// the way a pointer would. It draws nothing and never takes a click: a pointer at that spot
/// still reaches the SwiftUI control. Release builds and iOS get an empty view.
extension View {
    func pointTarget(_ key: String) -> some View {
        #if os(macOS) && DEBUG
        background(PointTargetView(key: key))
        #else
        self
        #endif
    }
}

#if DEBUG
/// What SwiftUI drop handlers received, newest last (DEBUG; read by the `pdrag` verb).
@MainActor enum DropTrace {
    static var log: [String] = []
    static func note(_ s: String) { log.append(s); if log.count > 20 { log.removeFirst() } }
}
#endif

#if os(macOS) && DEBUG
import AppKit

struct PointTargetView: NSViewRepresentable {
    let key: String

    func makeNSView(context: Context) -> Marker { Marker() }
    func updateNSView(_ view: Marker, context: Context) {
        view.key = key
        Marker.live.setObject(view, forKey: key as NSString)
    }

    final class Marker: NSView {
        /// The markers on screen, by key.
        static let live = NSMapTable<NSString, Marker>.strongToWeakObjects()
        var key = ""
        // Invisible to the pointer: the control drawn over it gets the click.
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    }
}
#endif
