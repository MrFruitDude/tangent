import SwiftUI
import TangentKit

/// The grip at the leading edge of a status row in Team settings › Workflow (PROP-02). Pressing it
/// and moving the pointer drags the row within its category; `onChange` reports how far (points,
/// down positive) and `onEnd` the distance when the pointer is let go.
///
/// On the Mac the grip is a small AppKit view, so the drag stays inside the window (no system
/// drag session, no pasteboard) and the row follows the pointer the way a list reorders on the
/// web. On iOS it is a SwiftUI drag.
struct WorkflowDragHandle: View {
    let stateId: String
    var onChange: (CGFloat) -> Void
    var onEnd: (CGFloat) -> Void

    var body: some View {
        ZStack {
            Image(systemName: "line.3.horizontal").font(.system(size: 9, weight: .medium)).foregroundStyle(Color.cText3.opacity(0.7))
            #if os(macOS)
            Grip(stateId: stateId, onChange: onChange, onEnd: onEnd)
            #endif
        }
        .frame(width: 14, height: 44).contentShape(Rectangle())
        #if os(iOS)
        .gesture(DragGesture(minimumDistance: 3).onChanged { onChange($0.translation.height) }.onEnded { onEnd($0.translation.height) })
        #endif
        .help("Drag to reorder")
    }
}

#if os(macOS)
import AppKit

private struct Grip: NSViewRepresentable {
    let stateId: String
    var onChange: (CGFloat) -> Void
    var onEnd: (CGFloat) -> Void

    func makeNSView(context: Context) -> WorkflowGripView { WorkflowGripView() }

    func updateNSView(_ view: WorkflowGripView, context: Context) {
        view.stateId = stateId
        view.onChange = onChange
        view.onEnd = onEnd
        WorkflowGripView.live.setObject(view, forKey: stateId as NSString)
    }
}

/// Tracks one press: mouse down on the grip, drags, mouse up. Distances are in window points.
final class WorkflowGripView: NSView {
    /// The grips on screen, by status id (automation finds where to press: `point-drag`).
    static let live = NSMapTable<NSString, WorkflowGripView>.strongToWeakObjects()
    var stateId = ""
    var onChange: ((CGFloat) -> Void)?
    var onEnd: ((CGFloat) -> Void)?
    private var start: NSPoint?

    // A grip can be dragged straight away, also in a window that is not in front.
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func resetCursorRects() { addCursorRect(bounds, cursor: start == nil ? .openHand : .closedHand) }

    override func mouseDown(with event: NSEvent) {
        start = event.locationInWindow
        window?.invalidateCursorRects(for: self)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let start else { return }
        onChange?(start.y - event.locationInWindow.y)
    }

    override func mouseUp(with event: NSEvent) {
        guard let start else { return }
        self.start = nil
        window?.invalidateCursorRects(for: self)
        onEnd?(start.y - event.locationInWindow.y)
    }
}
#endif
