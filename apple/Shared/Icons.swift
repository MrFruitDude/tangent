import SwiftUI
import CoreGraphics
import TangentKit

/// Status and priority icons, drawn with Core Graphics so the AppKit/UIKit list rows and
/// SwiftUI views share one implementation (and no image assets are needed).
enum IconDrawing {
    /// Status ring: dashed for backlog, empty for todo, pie-filled for started,
    /// solid with a check for done, solid with a cross for canceled.
    static func status(_ ctx: CGContext, in rect: CGRect, type: StateType, progress: Double, color: CGColor, background: CGColor) {
        let inset = rect.insetBy(dx: 1, dy: 1)
        let lw: CGFloat = max(1.25, rect.width / 10)
        ctx.saveGState()
        defer { ctx.restoreGState() }
        ctx.setStrokeColor(color)
        ctx.setFillColor(color)
        ctx.setLineWidth(lw)
        let ring = inset.insetBy(dx: lw / 2, dy: lw / 2)
        switch type {
        case .triage:
            ctx.fillEllipse(in: inset)
            ctx.setStrokeColor(background)
            ctx.setLineWidth(lw)
            let c = CGPoint(x: inset.midX, y: inset.midY), r = inset.width * 0.22
            ctx.move(to: CGPoint(x: c.x - r * 1.3, y: c.y - r * 0.5)); ctx.addLine(to: CGPoint(x: c.x + r * 1.3, y: c.y - r * 0.5))
            ctx.move(to: CGPoint(x: c.x + r * 1.3, y: c.y + r * 0.5)); ctx.addLine(to: CGPoint(x: c.x - r * 1.3, y: c.y + r * 0.5))
            ctx.strokePath()
        case .backlog:
            ctx.setLineDash(phase: 0, lengths: [ring.width * .pi / 12, ring.width * .pi / 12])
            ctx.strokeEllipse(in: ring)
        case .unstarted:
            ctx.strokeEllipse(in: ring)
        case .started:
            ctx.strokeEllipse(in: ring)
            let c = CGPoint(x: inset.midX, y: inset.midY)
            let r = ring.width / 2 - lw * 1.1
            ctx.move(to: c)
            ctx.addArc(center: c, radius: r, startAngle: -.pi / 2, endAngle: -.pi / 2 + 2 * .pi * progress, clockwise: false)
            ctx.closePath()
            ctx.fillPath()
        case .completed:
            ctx.fillEllipse(in: inset)
            ctx.setStrokeColor(background)
            ctx.setLineWidth(lw * 1.1)
            ctx.setLineCap(.round)
            ctx.setLineJoin(.round)
            let w = inset.width
            ctx.move(to: CGPoint(x: inset.minX + w * 0.28, y: inset.minY + w * 0.52))
            ctx.addLine(to: CGPoint(x: inset.minX + w * 0.44, y: inset.minY + w * 0.67))
            ctx.addLine(to: CGPoint(x: inset.minX + w * 0.72, y: inset.minY + w * 0.36))
            ctx.strokePath()
        case .canceled:
            ctx.fillEllipse(in: inset)
            ctx.setStrokeColor(background)
            ctx.setLineWidth(lw * 1.1)
            ctx.setLineCap(.round)
            let d = inset.width * 0.2
            let c = CGPoint(x: inset.midX, y: inset.midY)
            ctx.move(to: CGPoint(x: c.x - d, y: c.y - d)); ctx.addLine(to: CGPoint(x: c.x + d, y: c.y + d))
            ctx.move(to: CGPoint(x: c.x + d, y: c.y - d)); ctx.addLine(to: CGPoint(x: c.x - d, y: c.y + d))
            ctx.strokePath()
        }
    }

    /// Priority: three rising bars (filled to the level), a rounded alert tile for urgent,
    /// and three faint dots for no priority.
    static func priority(_ ctx: CGContext, in rect: CGRect, priority: Priority, color: CGColor, faint: CGColor, urgent: CGColor, background: CGColor) {
        ctx.saveGState()
        defer { ctx.restoreGState() }
        let r = rect.insetBy(dx: rect.width * 0.12, dy: rect.height * 0.12)
        switch priority {
        case .none:
            // Three short dashes.
            ctx.setFillColor(color.copy(alpha: 0.75) ?? color)
            let dw = r.width * 0.22, gap = (r.width - dw * 3) / 2, h = max(1.25, r.height * 0.1)
            for i in 0..<3 {
                let dash = CGRect(x: r.minX + CGFloat(i) * (dw + gap), y: r.midY - h / 2, width: dw, height: h)
                ctx.addPath(CGPath(roundedRect: dash, cornerWidth: h / 2, cornerHeight: h / 2, transform: nil))
            }
            ctx.fillPath()
        case .urgent:
            ctx.setFillColor(urgent)
            ctx.addPath(CGPath(roundedRect: r, cornerWidth: r.width * 0.22, cornerHeight: r.width * 0.22, transform: nil))
            ctx.fillPath()
            ctx.setFillColor(background)
            let bw = r.width * 0.14
            ctx.fill(CGRect(x: r.midX - bw / 2, y: r.minY + r.height * 0.2, width: bw, height: r.height * 0.38))
            ctx.fillEllipse(in: CGRect(x: r.midX - bw / 2, y: r.minY + r.height * 0.66, width: bw, height: bw))
        default:
            let filled = priority == .high ? 3 : priority == .medium ? 2 : 1
            let bw = r.width * 0.22, gap = (r.width - bw * 3) / 2
            for i in 0..<3 {
                let h = r.height * (0.4 + 0.3 * CGFloat(i))
                let bar = CGRect(x: r.minX + CGFloat(i) * (bw + gap), y: r.maxY - h, width: bw, height: h)
                ctx.setFillColor(i < filled ? color : faint)
                ctx.addPath(CGPath(roundedRect: bar, cornerWidth: bw * 0.3, cornerHeight: bw * 0.3, transform: nil))
                ctx.fillPath()
            }
        }
    }

    /// Unassigned: a dashed ring around a small head-and-shoulders glyph.
    static func unassigned(_ ctx: CGContext, in rect: CGRect, color: CGColor) {
        ctx.saveGState()
        defer { ctx.restoreGState() }
        ctx.setStrokeColor(color)
        ctx.setFillColor(color)
        ctx.setLineWidth(1)
        let ring = rect.insetBy(dx: 0.5, dy: 0.5)
        ctx.setLineDash(phase: 0, lengths: [ring.width * .pi / 14, ring.width * .pi / 14])
        ctx.strokeEllipse(in: ring)
        ctx.setLineDash(phase: 0, lengths: [])
        let w = rect.width
        ctx.fillEllipse(in: CGRect(x: rect.midX - w * 0.13, y: rect.minY + w * 0.24, width: w * 0.26, height: w * 0.26))
        ctx.addPath(CGPath(roundedRect: CGRect(x: rect.midX - w * 0.23, y: rect.minY + w * 0.56, width: w * 0.46, height: w * 0.2),
                           cornerWidth: w * 0.1, cornerHeight: w * 0.1, transform: nil))
        ctx.fillPath()
    }

    /// A pulse line (an error monitor's heartbeat), for the Sentry indicator.
    static func pulse(_ ctx: CGContext, in rect: CGRect, color: CGColor) {
        let s = rect.width / 24
        func pt(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: rect.minX + x * s, y: rect.minY + y * s) }
        ctx.saveGState()
        ctx.setStrokeColor(color)
        ctx.setLineWidth(2 * s + 0.2)
        ctx.setLineCap(.round)
        ctx.setLineJoin(.round)
        ctx.move(to: pt(2, 12))
        for (x, y) in [(6.0, 12.0), (9.0, 4.0), (15.0, 20.0), (18.0, 12.0), (22.0, 12.0)] { ctx.addLine(to: pt(x, y)) }
        ctx.strokePath()
        ctx.restoreGState()
    }

    /// Relation flag (blocked / blocking): a pole with a filled pennant, in a flipped context.
    static func flag(_ ctx: CGContext, in rect: CGRect, color: CGColor) {
        ctx.saveGState()
        defer { ctx.restoreGState() }
        let w = rect.width, h = rect.height
        let poleX = rect.minX + w * 0.2
        ctx.setStrokeColor(color)
        ctx.setFillColor(color)
        ctx.setLineWidth(max(1.3, w / 9))
        ctx.setLineCap(.round)
        ctx.move(to: CGPoint(x: poleX, y: rect.minY + h * 0.08))
        ctx.addLine(to: CGPoint(x: poleX, y: rect.maxY - h * 0.04))
        ctx.strokePath()
        let top = rect.minY + h * 0.1, bottom = rect.minY + h * 0.58
        ctx.move(to: CGPoint(x: poleX, y: top))
        ctx.addCurve(to: CGPoint(x: rect.maxX - w * 0.06, y: top + h * 0.04),
                     control1: CGPoint(x: poleX + w * 0.25, y: top - h * 0.08), control2: CGPoint(x: rect.maxX - w * 0.3, y: top + h * 0.14))
        ctx.addLine(to: CGPoint(x: rect.maxX - w * 0.06, y: bottom - h * 0.04))
        ctx.addCurve(to: CGPoint(x: poleX, y: bottom),
                     control1: CGPoint(x: rect.maxX - w * 0.3, y: bottom + h * 0.06), control2: CGPoint(x: poleX + w * 0.25, y: bottom - h * 0.12))
        ctx.closePath()
        ctx.fillPath()
    }

    /// A profile picture in a circle (flipped, top-left-origin contexts).
    static func picture(_ ctx: CGContext, in rect: CGRect, image: PlatformImage) {
        #if os(macOS)
        guard let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return }
        #else
        guard let cg = image.cgImage else { return }
        #endif
        ctx.saveGState()
        defer { ctx.restoreGState() }
        ctx.addEllipse(in: rect)
        ctx.clip()
        ctx.translateBy(x: rect.minX, y: rect.maxY)
        ctx.scaleBy(x: 1, y: -1)
        ctx.draw(cg, in: CGRect(origin: .zero, size: rect.size))
    }

    /// Initials avatar.
    static func avatar(_ ctx: CGContext, in rect: CGRect, initials: String, color: CGColor) {
        ctx.saveGState()
        defer { ctx.restoreGState() }
        ctx.setFillColor(color)
        ctx.fillEllipse(in: rect)
        TextDrawing.draw(ctx, initials, font: Typeface.platform((rect.height * 0.44).rounded(), .medium), color: CGColor(gray: 1, alpha: 1),
                         in: rect, align: .center)
    }
}

enum TextAlign { case left, center, right }

/// Core Text drawing in top-left-origin (flipped) contexts, shared by AppKit and UIKit rows.
enum TextDrawing {
    static func line(_ text: String, font: PlatformFont, color: CGColor) -> CTLine {
        let attrs: [NSAttributedString.Key: Any] = [.font: font, NSAttributedString.Key(kCTForegroundColorAttributeName as String): color]
        return CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attrs))
    }

    static func width(_ line: CTLine) -> CGFloat { CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil)) }

    static func width(_ text: String, font: PlatformFont) -> CGFloat { width(line(text, font: font, color: CGColor(gray: 0, alpha: 1))) }

    /// Draws one line of text vertically centred in `rect`, truncated with an ellipsis.
    @discardableResult
    static func draw(_ ctx: CGContext, _ text: String, font: PlatformFont, color: CGColor, in rect: CGRect, align: TextAlign = .left) -> CGFloat {
        var l = line(text, font: font, color: color)
        if width(l) > rect.width, rect.width > 0 {
            let token = line("…", font: font, color: color)
            l = CTLineCreateTruncatedLine(l, Double(rect.width), .end, token) ?? l
        }
        let w = width(l)
        var ascent: CGFloat = 0, descent: CGFloat = 0
        CTLineGetTypographicBounds(l, &ascent, &descent, nil)
        let x: CGFloat = switch align {
        case .left: rect.minX
        case .center: rect.midX - w / 2
        case .right: rect.maxX - w
        }
        // Snap the baseline and origin to device pixels so glyphs aren't resampled across two rows.
        let scale = max(1, abs(ctx.userSpaceToDeviceSpaceTransform.d))
        let baseline = ((rect.midY + (ascent - descent) / 2) * scale).rounded() / scale
        let originX = (x * scale).rounded() / scale
        ctx.saveGState()
        ctx.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        ctx.textPosition = CGPoint(x: originX, y: baseline)
        CTLineDraw(l, ctx)
        ctx.restoreGState()
        return min(w, rect.width)
    }
}

// MARK: SwiftUI wrappers

struct StatusIcon: View {
    var state: WorkflowState?
    var size: CGFloat = 14
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        Canvas { context, sz in
            guard let state else { return }
            context.withCGContext { ctx in
                IconDrawing.status(ctx, in: CGRect(origin: .zero, size: sz), type: state.type, progress: state.progress,
                                   color: PlatformColor(hexString: state.color).cgColor, background: Tokens.panel.resolvedCG(scheme))
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel(state?.name ?? "No status")
    }
}

struct PriorityIcon: View {
    var priority: Priority
    var size: CGFloat = 16
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        Canvas { context, sz in
            context.withCGContext { ctx in
                IconDrawing.priority(ctx, in: CGRect(origin: .zero, size: sz), priority: priority,
                                     color: Tokens.text2.resolvedCG(scheme), faint: Tokens.text3.resolvedCG(scheme).copy(alpha: 0.45)!,
                                     urgent: PlatformColor(hex: 0xF2994A).cgColor, background: Tokens.panel.resolvedCG(scheme))
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel(priority.title)
    }
}

struct Avatar: View {
    var user: User?
    var size: CGFloat = 18
    /// Bumps when a picture finishes loading, so the avatar draws it.
    @State private var loaded = 0

    var body: some View {
        if let user {
            let _ = loaded
            Group {
                // Their uploaded picture (PREF-14), else initials on their colour.
                if let url = user.avatarUrl, let image = MediaCache.shared.image(url) {
                    #if os(macOS)
                    Image(nsImage: image).resizable().scaledToFill()
                    #else
                    Image(uiImage: image).resizable().scaledToFill()
                    #endif
                } else {
                    Circle().fill(Color(hexString: user.color))
                        .overlay(Text(user.initials).font(.inter(size * 0.42, .semibold)).foregroundStyle(.white))
                }
            }
            .frame(width: size, height: size)
            .clipShape(Circle())
            .accessibilityLabel(user.name)
            .onReceive(NotificationCenter.default.publisher(for: MediaCache.didLoad)) { n in
                if let url = user.avatarUrl, n.object as? String == url { loaded += 1 }
            }
        } else {
            Circle().strokeBorder(Color.cText3, style: StrokeStyle(lineWidth: 1, dash: [2, 2]))
                .overlay(Image(systemName: "person.fill").font(.system(size: size * 0.45)).foregroundStyle(Color.cText3))
                .frame(width: size, height: size)
                .accessibilityLabel("Unassigned")
        }
    }
}

/// Keep the installing app in the byline while showing the person it credited.
struct AuthorAvatar: View {
    let user: User?
    let outside: OutsideAuthor?
    let size: CGFloat

    var body: some View {
        if let outside {
            // An app can supply an arbitrary web host. Never attach the Tangent session.
            AsyncImage(url: outside.portraitURL) { phase in
                if let image = phase.image {
                    image.resizable().scaledToFill()
                } else {
                    Circle().fill(Color.cAccent)
                        .overlay(Text(outside.initials).font(.inter(size * 0.42, .semibold)).foregroundStyle(.white))
                }
            }
            .frame(width: size, height: size)
            .clipShape(Circle())
            .accessibilityLabel(outside.name)
        } else {
            Avatar(user: user, size: size)
        }
    }
}

struct LabelDot: View {
    var color: String
    var body: some View { Circle().fill(Color(hexString: color)).frame(width: 8, height: 8) }
}

extension PlatformColor {
    /// Resolve a dynamic colour for a SwiftUI colour scheme.
    func resolvedCG(_ scheme: ColorScheme) -> CGColor {
        #if os(macOS)
        var out = cgColor
        NSAppearance(named: scheme == .dark ? .darkAqua : .aqua)?.performAsCurrentDrawingAppearance { out = self.cgColor }
        return out
        #else
        return resolvedColor(with: UITraitCollection(userInterfaceStyle: scheme == .dark ? .dark : .light)).cgColor
        #endif
    }
}

/// A Ribbon or Lucide icon from the asset catalog, drawn as a template in the current foreground colour.
struct Glyph: View {
    let name: String
    var size: CGFloat = 16
    var body: some View {
        Image(name.hasPrefix("ribbon.") ? name : "lucide.\(name)").resizable().renderingMode(.template).interpolation(.high)
            .frame(width: size, height: size)
    }
}

/// The round white bordered 28pt control face used on the right of the view bar. In dark it
/// has its own lighter fill and border (`SharedLook.roundFaceFill`), so it shows on the panel.
struct RoundFace: View {
    let glyph: String
    /// Marks a control whose setting differs from the default (filters applied, display changed).
    var on = false
    var body: some View {
        Glyph(name: glyph, size: 14).foregroundStyle(on ? Color.cText : Color.cText2)
            .frame(width: 28, height: 28)
            .background(on ? Color.cRoundFaceOn : Color.cRoundFaceFill, in: Circle())
            .overlay(Circle().strokeBorder(Color.cRoundFaceBorder, lineWidth: 1))
            .contentShape(Circle())
    }
}
