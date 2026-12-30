#if DEBUG
import AppKit
import Foundation

/// `ax-walk <log path>`: reads what an accessibility client (VoiceOver, a window manager, a
/// dictation app) reads from every element of the window. The log names each element before it is
/// asked, so when a label asks for itself without end and the app stops, the last line is the culprit.
/// Only an outside client makes SwiftUI build its whole tree: tools/check-accessibility.sh reads from outside.
///
/// `ax-go <page>`: opens a page that `go` has no word for: home, activity, agent-work, customers,
/// customer/<name>, documents, document/<title>, drafts, initiatives, initiative/<name>, pulse, releases,
/// reviews, automations, issue/<ID>, agent/<name> (the agent's page), agent-settings, new-view.
extension Automation {
    func accessibilityVerb(_ command: String, _ arg: String) -> String? {
        if command == "ax-go" { return openPage(arg) }
        guard command == "ax-walk" else { return nil }
        guard let window = NSApp.windows.first(where: { $0.isVisible && $0.canBecomeMain }) else { return "error no window" }
        FileManager.default.createFile(atPath: arg, contents: nil)
        guard let log = FileHandle(forWritingAtPath: arg) else { return "error cannot write \(arg)" }
        var count = 0, trail: [String] = []
        let attributes = ["AXRole", "AXRoleDescription", "AXDescription", "AXTitle", "AXHelp", "AXValue"]
        let read = NSSelectorFromString("accessibilityAttributeValue:")
        func walk(_ element: Any, _ depth: Int) {
            guard depth < 80, count < 20_000, let object = element as? NSObject else { return }
            count += 1
            let frame = (object as? NSAccessibilityElementProtocol)?.accessibilityFrame() ?? .zero
            trail.append(String(describing: type(of: object)))
            defer { trail.removeLast() }
            for attribute in attributes {
                log.write(Data("\(depth) \(attribute) \(trail.suffix(3).joined(separator: " > ")) \(frame.integral)\n".utf8))
                guard object.responds(to: read) else { continue }
                let value = object.perform(read, with: attribute)?.takeUnretainedValue()
                if let value, attribute != "AXRoleDescription" { log.write(Data("    = \(String(describing: value).prefix(80))\n".utf8)) }
            }
            let children = object.perform(read, with: "AXChildren")?.takeUnretainedValue() as? [Any] ?? []
            for child in children { walk(child, depth + 1) }
        }
        walk(window, 0)
        try? log.close()
        return "ok \(count) elements"
    }

    private func openPage(_ arg: String) -> String {
        let parts = arg.split(separator: "/", maxSplits: 1).map(String.init)
        let name = parts.count > 1 ? parts[1].lowercased() : ""
        switch parts.first {
        case "home": app.go(.home)
        case "activity": app.go(.activity)
        case "agent":
            guard let a = app.workspace.agentIdentities.values.first(where: { $0.name.lowercased() == name }) else { return "error unknown agent" }
            app.go(.agentActivity(a.id))
        case "agent-settings": app.go(.settings(.agent))
        case "agent-work": app.go(.agentWork)
        case "automations": app.go(.automations(nil))
        case "customers": app.go(.customers)
        case "customer":
            guard let c = app.workspace.customers.values.first(where: { $0.name.lowercased() == name }) else { return "error unknown customer" }
            app.go(.customer(c.id))
        case "documents": app.go(.documents)
        case "document":
            guard let d = app.workspace.documents.values.first(where: { $0.title.lowercased() == name }) else { return "error unknown document" }
            app.go(.document(d.id))
        case "drafts": app.go(.drafts)
        case "initiatives": app.go(.initiatives)
        case "initiative":
            guard let i = app.workspace.initiatives.values.first(where: { $0.name.lowercased() == name }) else { return "error unknown initiative" }
            app.go(.initiative(i.id))
        case "issue":
            guard let i = app.workspace.issue(forKey: name.uppercased()) else { return "error unknown issue" }
            app.open(i.id)
        case "new-view": app.newView(team: nil, kind: .issues)
        case "pulse": app.go(.pulse)
        case "releases": app.go(.releases)
        case "reviews": app.go(.reviews)
        default: return "error unknown page '\(arg)'"
        }
        return "ok"
    }
}
#endif
