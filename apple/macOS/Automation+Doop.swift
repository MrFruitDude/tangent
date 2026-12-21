#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Settings › Integrations › Doop and Doop link cards, through the same calls the views make.
///
///     doop state                  the Doop servers, whether the agent is installed, the listing's line
///     doop add <host>             fills the host field and presses Add
///     doop remove <host>          the host's Remove
///     doop reset                  Restore default
///     doop scroll                 scrolls Settings › Integrations to the Doop section
///     doop cards                  the plain link cards on screen (a private Doop canvas draws as one)
extension Automation {
    func doopVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "doop" else { return nil }
        let ui = DoopUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: doop <state|add|remove|reset|scroll|cards>" }
        let rest = words.count > 1 ? words[1] : ""
        func line() -> String {
            guard let s = ui.state else { return "error \(ui.status ?? "not loaded")" }
            let apps = (s.apps ?? []).map { "\($0.name)@\($0.redirectHost ?? "-") installed=\($0.installed) sessions=\($0.sessions)" }.joined(separator: ", ")
            return "hosts=\(s.hosts.joined(separator: ",")) editable=\(s.editable) apps=[\(apps)] health=\(s.health.map { "\($0.state): \($0.detail)" } ?? "-") recognised=\(DoopLinks.hosts.joined(separator: ","))"
        }
        switch sub {
        case "state":
            await ui.load(app)
            return line()
        case "add":
            if ui.state == nil { await ui.load(app) }
            ui.draft = rest
            let ok = await ui.add(app)
            return ok ? "ok \(line())" : "error \(ui.status ?? "failed")"
        case "remove":
            if ui.state == nil { await ui.load(app) }
            let ok = await ui.remove(app, rest)
            return ok ? "ok \(line())" : "error \(ui.status ?? "failed")"
        case "reset":
            let ok = await ui.restoreDefault(app)
            return ok ? "ok \(line())" : "error \(ui.status ?? "failed")"
        case "scroll":
            app.settingsScrollTarget = "integrations-doop"
            return "ok"
        case "cards":
            let cards = Self.linkCardViews()
            return cards.isEmpty ? "none" : cards.enumerated().map { i, c in
                guard let e = c.embed else { return "\(i + 1). -" }
                return "\(i + 1). \(e.provider.title) card \(Int(c.frame.width))x\(Int(c.frame.height)) title=\(LinkPreview.displayTitle(e)) url=\(e.url)"
            }.joined(separator: "\n")
        default:
            return "error unknown doop command \(sub)"
        }
    }

    static func linkCardViews() -> [LinkCardView] {
        guard let root = NSApp.windows.filter({ $0.isVisible && $0.contentView != nil }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height })?.contentView else { return [] }
        var out: [LinkCardView] = []
        func walk(_ v: NSView) {
            if let r = v as? LinkCardView { out.append(r) }
            v.subviews.forEach(walk)
        }
        walk(root)
        return out.sorted { $0.convert($0.bounds.origin, to: nil).y > $1.convert($1.bounds.origin, to: nil).y }
    }
}
#endif
