import Foundation
import TangentKit
#if os(macOS)
import AppKit
typealias InlineEmojiView = NSImageView
#else
import UIKit
typealias InlineEmojiView = UIImageView
#endif

/// Workspace emoji written `:name:` in Markdown (comments, descriptions, updates), drawn as
/// their image. The text stays `:name:`: `MarkdownStyler` hides the name and leaves an
/// emoji-wide gap after the first colon, marked with `key`; the text view puts an image view
/// over each gap (`MarkdownNSTextView.layoutInlineEmoji`). A name that is not a workspace
/// emoji stays text (`CustomEmojiSpans`).
@MainActor
enum InlineEmoji {
    static let key = NSAttributedString.Key("TangentInlineEmoji")

    /// The image's side for text of `size` points.
    static func side(_ size: CGFloat) -> CGFloat { (size * 1.25).rounded() }

    struct Placement {
        var key: String
        var url: String
        var name: String
        var frame: CGRect
    }

    /// Styles the spans: the first colon keeps the place (invisible, widened to the image),
    /// the rest takes no space. Returns the ranges it styled.
    @discardableResult
    static func style(_ s: NSMutableAttributedString, size: CGFloat, font: PlatformFont, url: (String) -> String?, skip: (NSRange) -> Bool) -> [NSRange] {
        let spans = CustomEmojiSpans.find(in: s.string, url: url).filter { !skip($0.range) }
        guard !spans.isEmpty else { return [] }
        let colon = (":" as NSString).size(withAttributes: [.font: font]).width
        for e in spans {
            let first = NSRange(location: e.range.location, length: 1)
            s.addAttributes([.foregroundColor: PlatformColor.clear, .kern: side(size) + 2 - colon, key: e.url + "\u{0}" + e.name], range: first)
            let rest = NSRange(location: e.range.location + 1, length: e.range.length - 1)
            s.addAttributes([.font: Typeface.platform(0.01), .foregroundColor: PlatformColor.clear, .kern: -0.01], range: rest)
        }
        return spans.map(\.range)
    }

    /// Where each marked gap is, in the text view's coordinates (flipped on both platforms).
    static func placements(storage: NSTextStorage, layoutManager lm: NSLayoutManager, container tc: NSTextContainer, origin: CGPoint, size: CGFloat) -> [Placement] {
        guard storage.length > 0 else { return [] }
        var out: [Placement] = []
        let side = side(size)
        storage.enumerateAttribute(key, in: NSRange(location: 0, length: storage.length)) { value, range, _ in
            guard let v = value as? String else { return }
            let parts = v.split(separator: "\u{0}", maxSplits: 1).map(String.init)
            guard let url = parts.first else { return }
            let glyph = lm.glyphIndexForCharacter(at: range.location)
            guard glyph < lm.numberOfGlyphs else { return }
            let line = lm.lineFragmentRect(forGlyphAt: glyph, effectiveRange: nil)
            let at = lm.location(forGlyphAt: glyph)
            // Sits on the baseline like a glyph, dipping a little below it.
            let baseline = line.minY + at.y
            let frame = CGRect(x: origin.x + line.minX + at.x + 1, y: origin.y + baseline - side * 0.82, width: side, height: side)
            out.append(Placement(key: "\(range.location)|\(url)", url: url, name: parts.count > 1 ? parts[1] : "", frame: frame))
        }
        return out
    }

    static func makeView(_ p: Placement) -> InlineEmojiView {
        let iv = InlineEmojiView()
        #if os(macOS)
        iv.imageScaling = .scaleProportionallyUpOrDown
        iv.toolTip = ":\(p.name):"
        iv.setAccessibilityLabel(":\(p.name):")
        #else
        iv.contentMode = .scaleAspectFit
        iv.accessibilityLabel = ":\(p.name):"
        #endif
        return iv
    }

    static func update(_ iv: InlineEmojiView, _ p: Placement) {
        if iv.image == nil, let image = MediaCache.shared.image(p.url) { iv.image = image }
    }

    /// Places, updates and removes the image views of a text view's emoji.
    static func layout(in host: PlatformHostView, storage: NSTextStorage?, layoutManager: NSLayoutManager?, container: NSTextContainer?,
                       origin: CGPoint, size: CGFloat, views: inout [String: InlineEmojiView]) {
        var live = Set<String>()
        if let storage, let layoutManager, let container {
            for p in placements(storage: storage, layoutManager: layoutManager, container: container, origin: origin, size: size) {
                live.insert(p.key)
                let iv = views[p.key] ?? makeView(p)
                views[p.key] = iv
                if iv.superview !== host { host.addSubview(iv) }
                iv.frame = p.frame
                update(iv, p)
            }
        }
        for (k, v) in views where !live.contains(k) { v.removeFromSuperview(); views[k] = nil }
    }
}

#if os(macOS)
typealias PlatformHostView = NSView
#else
typealias PlatformHostView = UIView
#endif
