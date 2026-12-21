#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Rich link embeds (Figma snapshots, Loom/YouTube/Descript/Tella videos) on screen, through the
/// same view methods a click or the refresh button calls. Never sends input events.
///
///     embeds                       each rich embed on screen, top to bottom: provider, size, status, title, subtitle, image, player
///     embeds hover <n> on|off      show or hide the n-th embed's refresh button as a pointer over it would (from 1)
///     embeds refresh <n>           the refresh button: a new snapshot from the vendor, through the server
///     embeds click <n>             a click on the media: a video plays in place (a design opens in Figma)
///     embeds stop <n>              stop the n-th embed's player
extension Automation {
    func embedsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "embeds" else { return nil }
        let views = Self.richEmbedViews()
        let words = arg.split(separator: " ").map(String.init)
        guard let sub = words.first else {
            return views.isEmpty ? "none" : views.enumerated().map { "\($0.offset + 1). \($0.element.summary)" }.joined(separator: "\n")
        }
        guard words.count >= 2, let n = Int(words[1]), views.indices.contains(n - 1) else { return "error no embed \(words.count > 1 ? words[1] : "?") (\(views.count) on screen)" }
        let v = views[n - 1]
        switch sub {
        case "hover": v.forceHover = words.count < 3 || words[2] != "off"
        case "refresh":
            guard v.editable else { return "error the text is read-only: refresh while editing" }
            v.refresh()
            for _ in 0..<50 where RichEmbedCache.shared.isLoading(v.embed?.url ?? "") { try? await Task.sleep(for: .milliseconds(100)) }
        case "click": v.activate()
        case "stop": v.stopPlayer()
        default: return "error usage: embeds [hover <n> on|off | refresh <n> | click <n> | stop <n>]"
        }
        try? await Task.sleep(for: .milliseconds(300))
        return v.summary
    }

    static func richEmbedViews() -> [RichEmbedView] {
        guard let root = NSApp.windows.filter({ $0.isVisible && $0.contentView != nil }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height })?.contentView else { return [] }
        var out: [RichEmbedView] = []
        func walk(_ v: NSView) {
            if let r = v as? RichEmbedView { out.append(r) }
            v.subviews.forEach(walk)
        }
        walk(root)
        return out.sorted { $0.convert($0.bounds.origin, to: nil).y > $1.convert($1.bounds.origin, to: nil).y }
    }
}
#endif
