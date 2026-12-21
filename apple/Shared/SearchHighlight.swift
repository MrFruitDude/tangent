import CoreGraphics
import CoreText
import Foundation
import TangentKit

/// Drawing search matches in list rows: a tinted box behind each matched part of the title, and
/// the matching line of a description or comment after it, dimmed, with its matches marked too.
extension RowRenderer {
    static var snippetFont: PlatformFont { Typeface.platform(12.5, .regular) }

    static func drawTitle(_ ctx: CGContext, _ model: IssueRowModel, font: PlatformFont, palette p: RowPalette, in rect: CGRect) {
        guard !model.titleHighlights.isEmpty || model.snippet != nil else {
            TextDrawing.draw(ctx, model.title, font: font, color: p.text, in: rect)
            return
        }
        let used = TextDrawing.drawMarked(ctx, model.title, ranges: model.titleHighlights, font: font, color: p.text, mark: p.accent, in: rect)
        guard let snippet = model.snippet, rect.width - used > 80 else { return }
        let x = rect.minX + used + 10
        TextDrawing.drawMarked(ctx, snippet.text, ranges: snippet.ranges, font: snippetFont, color: p.text3, mark: p.accent,
                               in: CGRect(x: x, y: rect.minY, width: rect.maxX - x, height: rect.height))
    }
}

extension TextDrawing {
    /// Like `draw`, with a rounded tint behind each range. Returns the width drawn.
    @discardableResult
    static func drawMarked(_ ctx: CGContext, _ text: String, ranges: [NSRange], font: PlatformFont, color: CGColor, mark: CGColor, in rect: CGRect) -> CGFloat {
        var l = line(text, font: font, color: color)
        let full = width(l)
        let truncated = full > rect.width && rect.width > 0
        if truncated { l = CTLineCreateTruncatedLine(l, Double(rect.width), .end, line("…", font: font, color: color)) ?? l }
        let w = min(width(l), rect.width)
        var ascent: CGFloat = 0, descent: CGFloat = 0
        CTLineGetTypographicBounds(l, &ascent, &descent, nil)
        // Offsets come from the untruncated line; boxes past the visible width are clipped.
        let fullLine = Self.line(text, font: font, color: color)
        let length = (text as NSString).length
        ctx.saveGState()
        ctx.clip(to: CGRect(x: rect.minX, y: rect.minY, width: w, height: rect.height))
        ctx.setFillColor(mark.copy(alpha: 0.22) ?? mark)
        for r in ranges where r.location >= 0 && r.location + r.length <= length && r.length > 0 {
            let a = CTLineGetOffsetForStringIndex(fullLine, r.location, nil)
            let b = CTLineGetOffsetForStringIndex(fullLine, r.location + r.length, nil)
            let box = CGRect(x: rect.minX + a - 1.5, y: rect.midY - (ascent + descent) / 2 - 2, width: b - a + 3, height: ascent + descent + 4)
            ctx.addPath(CGPath(roundedRect: box, cornerWidth: 3, cornerHeight: 3, transform: nil))
        }
        ctx.fillPath()
        ctx.restoreGState()
        draw(ctx, text, font: font, color: color, in: rect)
        return w
    }
}
