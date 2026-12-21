import CoreGraphics
import Foundation

// Usage: winshot <app-name|pid> <out.png>
// Captures that app's main window from the window server's own buffer, so it works while the
// window is in the background or covered. Needs no focus and sends no input.
let args = CommandLine.arguments
guard args.count == 3 else { print("usage: winshot <app-name|pid> <out.png>"); exit(2) }
let target = args[1], out = args[2]
let pid = Int32(target)
let list = CGWindowListCopyWindowInfo([.excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
let windows = list.filter { w in
    guard (w[kCGWindowLayer as String] as? Int) == 0 else { return false }
    if let pid { return (w[kCGWindowOwnerPID as String] as? Int32) == pid }
    return (w[kCGWindowOwnerName as String] as? String) == target
}
// The largest window is the main one (menus and popovers are smaller).
func area(_ w: [String: Any]) -> CGFloat {
    let b = w[kCGWindowBounds as String] as? [String: CGFloat] ?? [:]
    return (b["Width"] ?? 0) * (b["Height"] ?? 0)
}
guard let win = windows.max(by: { area($0) < area($1) }), let id = win[kCGWindowNumber as String] as? Int else {
    print("no window for \(target)"); exit(1)
}
let p = Process()
p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
p.arguments = ["-x", "-o", "-l\(id)", out]
try p.run()
p.waitUntilExit()
print(out)
