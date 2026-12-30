#if DEBUG
import AppKit
import Foundation

/// `background close|open|pause|state`: Tangent without a window, as the red button, the menu bar
/// item's Open and its Pause do it. Prints windows, Dock icon, menu bar item, sync and memory.
extension Automation {
    func backgroundVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "background" else { return nil }
        let mode = BackgroundMode.shared
        switch arg {
        case "close":
            BackgroundMode.testing = true
            BackgroundMode.windows.forEach { $0.close() }
            try? await Task.sleep(for: .seconds(4))
        case "open":
            mode.open()
            try? await Task.sleep(for: .seconds(1.5))
        case "pause":
            mode.togglePause()
            try? await Task.sleep(for: .seconds(1))
        case "state": break
        default: return "error usage: background close|open|pause|state"
        }
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
        _ = withUnsafeMutablePointer(to: &info) { p in
            p.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) }
        }
        return "windows=\(BackgroundMode.windows.count) background=\(mode.isActive) dock=\(NSApp.activationPolicy() == .regular) item=\(mode.hasItem) "
            + "paused=\(mode.isPaused) sync=\(app.sync.status) issues=\(app.workspace.issues.count) memory=\(info.phys_footprint / 1_048_576)MB"
    }
}
#endif
