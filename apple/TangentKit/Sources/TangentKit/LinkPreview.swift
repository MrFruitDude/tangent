import Foundation

/// Link preview titles (EDIT-17). A page title is fetched only when the author picks "Show a
/// preview" for an address they pasted, from the author's machine, and is then written into the
/// Markdown as the link text (`[Title](url)`). Showing a preview never fetches anything, so
/// opening an issue doesn't tell other sites who looked at it or from where.
public enum LinkPreview {
    /// What a preview card reads: the stored title, else a name made from the address.
    public static func displayTitle(_ e: MarkdownBlocks.LinkEmbed) -> String {
        e.title ?? fallbackTitle(e)
    }

    /// A readable name from the address alone.
    public static func fallbackTitle(_ e: MarkdownBlocks.LinkEmbed) -> String {
        guard let u = URL(string: e.url) else { return e.url }
        let parts = u.path.split(separator: "/").map(String.init)
        switch e.provider {
        case .youtube, .vimeo: return "\(e.provider.title) video"
        case .loom: return "Loom recording"
        case .figma: return parts.count >= 3 ? parts[2].replacingOccurrences(of: "-", with: " ") : "Figma file"
        case .github:
            if parts.count >= 4, ["pull", "issues"].contains(parts[2]) { return "\(parts[0])/\(parts[1]) #\(parts[3])" }
            return parts.prefix(2).joined(separator: "/")
        case .googleDocs: return "Google document"
        case .miro: return "Miro board"
        case .codepen: return "CodePen"
        case .descript: return "Descript video"
        case .tella: return "Tella video"
        case .doop: return DoopLinks.frame(e.url) != nil ? "Doop frame" : "Doop canvas"
        }
    }

    /// The page's `og:title`, else its `<title>`.
    public static func extractTitle(_ html: String) -> String? {
        for pattern in [#"<meta[^>]+property=["']og:title["'][^>]+content=["']([^"']+)["']"#, #"<title[^>]*>([^<]+)</title>"#] {
            if let r = html.range(of: pattern, options: [.regularExpression, .caseInsensitive]) {
                let m = String(html[r])
                if let c = m.range(of: #"content=["']([^"']+)"#, options: .regularExpression) {
                    return clean(String(m[c].dropFirst(9)))
                }
                if let open = m.firstIndex(of: ">"), let close = m.range(of: "</", options: .backwards) {
                    let t = clean(String(m[m.index(after: open)..<close.lowerBound]))
                    if !t.isEmpty { return t }
                }
            }
        }
        return nil
    }

    static func clean(_ s: String) -> String {
        s.replacingOccurrences(of: "&amp;", with: "&").replacingOccurrences(of: "&quot;", with: "\"").replacingOccurrences(of: "&#39;", with: "'")
            .components(separatedBy: .whitespacesAndNewlines).filter { !$0.isEmpty }.joined(separator: " ")
    }

    /// Writes a fetched title into the preview line for `url` nearest to `near`: the bare
    /// address becomes `[Title](url)`. The selection stays on the same text. Nil when that
    /// line is gone or already titled.
    public static func applyTitle(_ text: String, url: String, near: Int, title: String, selection: NSRange) -> MarkdownEdit? {
        let t = clean(title)
        guard !t.isEmpty, t != url else { return nil }
        let candidates = MarkdownBlocks.linkEmbeds(in: text).filter { $0.url == url && $0.title == nil }
        guard let e = candidates.min(by: { abs($0.line.location - near) < abs($1.line.location - near) }) else { return nil }
        let label = t.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "[", with: "\\[").replacingOccurrences(of: "]", with: "\\]")
        let md = "[\(label)](\(url))"
        let ns = text as NSString
        let lineText = ns.substring(with: e.line)
        let lead = (lineText as NSString).range(of: url)
        guard lead.location != NSNotFound else { return nil }
        let r = NSRange(location: e.line.location + lead.location, length: lead.length)
        let out = ns.replacingCharacters(in: r, with: md)
        let delta = (md as NSString).length - r.length
        var sel = selection
        if sel.location >= NSMaxRange(r) { sel.location += delta } else if sel.location > r.location { sel = NSRange(location: r.location + (md as NSString).length, length: 0) }
        return MarkdownEdit(out, sel)
    }

    /// Fetches a page title: the author's explicit "Show a preview", never a viewer's display.
    /// `load` is the network call (injected so tests can count calls).
    public static func fetchTitle(_ url: String, load: @Sendable (URL) async throws -> Data) async -> String? {
        guard let u = URL(string: url), u.scheme == "https" || u.scheme == "http" else { return nil }
        guard let data = try? await load(u) else { return nil }
        return extractTitle(String(decoding: data.prefix(200_000), as: UTF8.self))
    }
}
