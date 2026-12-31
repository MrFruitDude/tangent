import SwiftUI
import TangentKit

/// An agent's avatar: a character in the agent's colour on a rounded square. People are circles.
struct AgentBlob: View {
    var color: String
    var look: AgentLook?
    var size: CGFloat = 18

    var body: some View {
        let look = look ?? AgentLook()
        let ink: Color = AgentLook.darkInk(on: color) ? .black : .white
        Canvas { @Sendable [color, size] context, canvas in
            context.scaleBy(x: canvas.width / 100, y: canvas.height / 100)
            var head = context
            head.turn(look.tilt, around: CGPoint(x: 50, y: 70))
            head.fill(Self.head, with: .color(Color(hexString: color)))
            // Eyes and mouth would vanish at list size: draw the face larger there.
            let zoom = size < 28 ? 1.4 : 1.12
            var face = head
            face.translateBy(x: 50 + look.lookX * 10, y: (size < 28 ? 52 : 53) + look.lookY * 9)
            face.scaleBy(x: zoom, y: zoom)
            face.translateBy(x: -21, y: -21)
            if let eyes = BlobShapes.eyes[look.eyes] {
                face.fill(eyes.left.offsetBy(dx: -look.spacing, dy: 3), with: .color(ink))
                face.fill(eyes.right.offsetBy(dx: look.spacing, dy: 3), with: .color(ink))
            }
            if let mouth = BlobShapes.mouths[look.mouth] {
                face.fill(mouth.offsetBy(dx: 6, dy: 25), with: .color(ink))
            }
        }
        .background { look.background.map { Color(hexString: $0) } ?? Color(hexString: color).opacity(0.28) }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: size * 0.28))
    }

    nonisolated static let head = Path { p in
        p.move(to: CGPoint(x: 95, y: 53.33))
        p.addCurve(to: CGPoint(x: 50, y: 10), control1: CGPoint(x: 95, y: 29.4), control2: CGPoint(x: 74.85, y: 10))
        p.addCurve(to: CGPoint(x: 5, y: 53.33), control1: CGPoint(x: 25.15, y: 10), control2: CGPoint(x: 5, y: 29.4))
        p.addLine(to: CGPoint(x: 5, y: 140))
        p.addLine(to: CGPoint(x: 95, y: 140))
        p.closeSubpath()
    }
}

private extension GraphicsContext {
    mutating func turn(_ degrees: Double, around c: CGPoint) {
        translateBy(x: c.x, y: c.y)
        rotate(by: .degrees(degrees))
        translateBy(x: -c.x, y: -c.y)
    }
}

extension IconDrawing {
    /// `AgentBlob` in a list row, which is drawn with Core Graphics (top-left origin). Same shapes
    /// and measures.
    @MainActor static func agent(_ ctx: CGContext, in rect: CGRect, color: String, look: AgentLook?) {
        let look = look ?? AgentLook()
        let small = rect.width < 28
        ctx.saveGState()
        defer { ctx.restoreGState() }
        ctx.addPath(CGPath(roundedRect: rect, cornerWidth: rect.width * 0.28, cornerHeight: rect.width * 0.28, transform: nil))
        ctx.clip()
        ctx.setFillColor(look.background.map { RowRenderer.cg($0) } ?? RowRenderer.cg(color).copy(alpha: 0.28) ?? RowRenderer.cg(color))
        ctx.fill(rect)
        ctx.translateBy(x: rect.minX, y: rect.minY)
        ctx.scaleBy(x: rect.width / 100, y: rect.height / 100)
        ctx.translateBy(x: 50, y: 70)
        ctx.rotate(by: CGFloat(look.tilt) * .pi / 180)
        ctx.translateBy(x: -50, y: -70)
        ctx.setFillColor(RowRenderer.cg(color))
        ctx.addPath(AgentBlob.head.cgPath)
        ctx.fillPath()
        let zoom: CGFloat = small ? 1.4 : 1.12
        ctx.translateBy(x: 50 + look.lookX * 10, y: (small ? 52 : 53) + look.lookY * 9)
        ctx.scaleBy(x: zoom, y: zoom)
        ctx.translateBy(x: -21, y: -21)
        ctx.setFillColor(CGColor(gray: AgentLook.darkInk(on: color) ? 0 : 1, alpha: 1))
        if let eyes = BlobShapes.eyes[look.eyes] {
            ctx.addPath(eyes.left.offsetBy(dx: -look.spacing, dy: 3).cgPath)
            ctx.fillPath()
            ctx.addPath(eyes.right.offsetBy(dx: look.spacing, dy: 3).cgPath)
            ctx.fillPath()
        }
        if let mouth = BlobShapes.mouths[look.mouth] {
            ctx.addPath(mouth.offsetBy(dx: 6, dy: 25).cgPath)
            ctx.fillPath()
        }
    }
}
