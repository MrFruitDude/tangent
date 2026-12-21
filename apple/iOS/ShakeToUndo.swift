import SwiftUI
import UIKit
import TangentKit

// Shake to undo on iOS (KEY-13): a shake asks whether to take back the last delete, move,
// archive or edit, as ⌘Z does on the Mac (`Workspace.undo`).

extension Notification.Name {
    static let tangentDeviceShaken = Notification.Name("TangentDeviceShaken")
}

extension UIWindow {
    open override func motionEnded(_ motion: UIEvent.EventSubtype, with event: UIEvent?) {
        if motion == .motionShake { NotificationCenter.default.post(name: .tangentDeviceShaken, object: nil) }
        super.motionEnded(motion, with: event)
    }
}

struct ShakeToUndo: ViewModifier {
    @Environment(AppModel.self) private var app
    @State private var asking: String?

    func body(content: Content) -> some View {
        content
            .onReceive(NotificationCenter.default.publisher(for: .tangentDeviceShaken)) { _ in
                if let title = app.workspace.undoTitle { asking = title }
            }
            .alert(asking ?? "", isPresented: Binding(get: { asking != nil }, set: { if !$0 { asking = nil } })) {
                Button("Undo") { app.undoLastAction(); asking = nil }
                Button("Cancel", role: .cancel) { asking = nil }
            }
    }
}
