// Reads a running app the way VoiceOver, a window manager or a dictation app does: every element of
// its windows, from outside, through AXUIElementCopyMultipleAttributeValues.
//
//   axread <pid> [--min <elements>] [--expect <text>]…
//
// Prints one line per element: the role and frame before its labels are asked, then what it says. When the
// app dies or stops answering, the last lines name the element. It takes a process id only, so it can
// never read another copy of the app by its name.
//
// Exit: 0 read everything, 1 the app died or stopped answering, 2 no window or too few elements,
// 3 an expected text was not read, 77 this process may not use accessibility (it never asks for it)
// or the screen is locked.
import ApplicationServices
import Foundation

setbuf(stdout, nil)
guard AXIsProcessTrusted() else { print("not allowed to use accessibility"); exit(77) }
// While the screen is locked, macOS hands out the app itself in place of its windows (seen on 27.2, Finder too).
if (CGSessionCopyCurrentDictionary() as? [String: Any])?["CGSSessionScreenIsLocked"] as? Bool == true { print("the screen is locked"); exit(77) }
var args = Array(CommandLine.arguments.dropFirst())
guard let first = args.first, let pid = pid_t(first) else { print("usage: axread <pid> [--min n] [--expect text]…"); exit(64) }
args.removeFirst()
var least = 1, expected: [String] = []
while args.count > 1 {
    let (name, value) = (args.removeFirst(), args.removeFirst())
    if name == "--min" { least = Int(value) ?? 1 } else if name == "--expect" { expected.append(value) }
}

let texts = ["AXDescription", "AXTitle", "AXHelp", "AXValue"]
let attributes = ["AXRole"] + texts + ["AXChildren"]
var count = 0, read: Set<String> = []

func value(_ element: AXUIElement, _ name: String) -> (AXError, CFTypeRef?) {
    var out: CFTypeRef?
    let error = AXUIElementCopyAttributeValue(element, name as CFString, &out)
    return (error, out)
}

/// An element can vanish while the page changes; an app that is gone or hangs cannot be asked again.
func requireAlive(_ error: AXError, _ path: String) {
    if error == .invalidUIElement, kill(pid, 0) == 0 { return }
    usleep(300_000)  // a crashing process takes a moment to go
    let again = value(AXUIElementCreateApplication(pid), "AXRole").0
    if kill(pid, 0) == 0, again == .success { return }
    print("\n!! the app \(kill(pid, 0) == 0 ? "stopped answering" : "died") while this element was read: \(path)")
    exit(1)
}

func walk(_ element: AXUIElement, _ parents: [String]) {
    guard parents.count < 100, count < 20_000 else { return }
    count += 1
    let role = value(element, "AXRole").1 as? String ?? "?"
    var frame = CGRect.zero
    if let box = value(element, "AXFrame").1, CFGetTypeID(box) == AXValueGetTypeID() { AXValueGetValue(box as! AXValue, .cgRect, &frame) }
    let path = parents + [role]
    print(String(repeating: "  ", count: parents.count) + role, "\(Int(frame.minX)),\(Int(frame.minY)) \(Int(frame.width))x\(Int(frame.height))", terminator: "")
    var out: CFArray?
    let error = AXUIElementCopyMultipleAttributeValues(element, attributes as CFArray, [], &out)
    guard error == .success, let values = out as? [Any], values.count == attributes.count else {
        requireAlive(error, path.joined(separator: " > ")); print(); return
    }
    for (name, value) in zip(texts, values.dropFirst()) {
        guard let text = value as? String, !text.isEmpty else { continue }
        read.insert(text)
        print(" \(name.dropFirst(2))=\"\(text.prefix(120).replacingOccurrences(of: "\n", with: " "))\"", terminator: "")
    }
    print()
    for child in values.last as? [AXUIElement] ?? [] { walk(child, path) }
}

let app = AXUIElementCreateApplication(pid)
AXUIElementSetMessagingTimeout(app, 5)
let (error, found) = value(app, "AXWindows")
guard let windows = found as? [AXUIElement], !windows.isEmpty else {
    requireAlive(error, "AXApplication"); print("no window"); exit(2)
}
for window in windows { AXUIElementSetMessagingTimeout(window, 5); walk(window, []) }
requireAlive(value(app, "AXRole").0, "after the last element")
print("\(count) elements")
if count < least { print("!! expected at least \(least) elements"); exit(2) }
let missing = expected.filter { !read.contains($0) }
if !missing.isEmpty { print("!! not read: \(missing.joined(separator: " | "))"); exit(3) }
