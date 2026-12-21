import SwiftUI

/// Empty-state illustrations (T020) use Ribbon vectors with light and dark variants
/// or native shapes in the theme’s inks. Every drawing is
/// original to Tangent; only the size and placement follow the familiar empty-state layout
/// (`PageEmpty` with `art`).
enum EmptyArt: Equatable {
    case issues, filtered, triage, inbox, cycles, projects, views, initiatives, documents, search, reviews, updates
    /// A page without its own drawing: its glyph on two stacked cards.
    case glyph(String)

    /// The drawing's own width at 80 pt tall.
    var width: CGFloat {
        switch self {
        case .issues, .inbox: 80 * 144 / 104
        case .filtered: 108
        case .triage: 104
        case .cycles: 80
        case .projects: 88
        case .views: 96
        case .initiatives: 84
        case .documents: 72
        case .search: 80
        case .reviews: 92
        case .updates: 104
        case .glyph: 80
        }
    }

    /// The name automation and evidence use (`empty-art` in the state reply).
    var name: String {
        switch self {
        case .glyph(let g): "glyph:\(g)"
        default: "\(self)"
        }
    }
}

struct EmptyArtView: View {
    let art: EmptyArt
    var height: CGFloat = 80

    var body: some View {
        let scale = height / 80
        return drawing
            .frame(width: art.width, height: 80, alignment: .topLeading)
            .scaleEffect(scale, anchor: .topLeading)
            .frame(width: art.width * scale, height: height, alignment: .topLeading)
            .accessibilityHidden(true)
    }

    @ViewBuilder private var drawing: some View {
        switch art {
        case .issues: Image("ribbon.empty-issues").resizable().scaledToFit()
        case .filtered: FilteredArt()
        case .triage: TriageArt()
        case .inbox: Image("ribbon.empty-inbox").resizable().scaledToFit()
        case .cycles: CyclesArt()
        case .projects: ProjectsArt()
        case .views: ViewsArt()
        case .initiatives: InitiativesArt()
        case .documents: DocumentsArt()
        case .search: SearchArt()
        case .reviews: ReviewsArt()
        case .updates: UpdatesArt()
        case .glyph(let g): GlyphArt(glyph: g)
        }
    }
}

/// The key cap inside an empty state's filled action: a thin light edge on the accent.
struct EmptyKeyCap: View {
    let key: String
    var body: some View {
        Text(key).font(.inter(11, .medium)).foregroundStyle(Color.white.opacity(0.9))
            .padding(.horizontal, 4).frame(minWidth: 17, minHeight: 17)
            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Color.white.opacity(0.4), lineWidth: 1))
    }
}

// MARK: Inks

/// The three inks every drawing uses: faint outlines, a stronger outline for the part in focus,
/// and solid ink for the one detail that carries the meaning. Fills use the page's own panel,
/// so overlapping shapes hide what's behind them.
private enum Ink {
    static var faint: Color { Color.cText3.opacity(0.55) }
    static var line: Color { Color.cText3 }
    static var solid: Color { Color.cText2 }
    static var muted: Color { Color.cText3.opacity(0.45) }
    static var base: Color { Color.cPanel }
    static let stroke = StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round)
    static let dashed = StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round, dash: [1, 3.5])
}

/// A shape filled with the panel and outlined: the building block of every drawing.
private struct Plate<S: Shape>: View {
    let shape: S
    var outline: Color = Ink.faint
    var fill: Color = Ink.base
    var style: StrokeStyle = Ink.stroke
    var body: some View {
        shape.fill(fill).overlay(shape.stroke(outline, style: style))
    }
}

/// A path in the drawing's own 80-pt-tall coordinates.
private struct Lines: Shape {
    let build: @Sendable (inout Path) -> Void
    func path(in rect: CGRect) -> Path { var p = Path(); build(&p); return p }
}

private func box(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ r: CGFloat) -> Lines {
    Lines { $0.addRoundedRect(in: CGRect(x: x, y: y, width: w, height: h), cornerSize: CGSize(width: r, height: r)) }
}

private func circle(_ cx: CGFloat, _ cy: CGFloat, _ r: CGFloat) -> Lines {
    Lines { $0.addEllipse(in: CGRect(x: cx - r, y: cy - r, width: r * 2, height: r * 2)) }
}

private func poly(_ points: [CGPoint], closed: Bool = true) -> Lines {
    Lines { p in
        guard let first = points.first else { return }
        p.move(to: first)
        for pt in points.dropFirst() { p.addLine(to: pt) }
        if closed { p.closeSubpath() }
    }
}

private func pt(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: y) }

// MARK: Drawings

/// Ghost rows behind a lens that finds nothing.
private struct FilteredArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            ForEach(0..<3, id: \.self) { i in
                let y = CGFloat(8 + i * 24)
                box(4, y, 70, 16, 5).stroke(Ink.faint, style: Ink.dashed)
                circle(14, y + 8, 3.5).stroke(Ink.faint, style: Ink.stroke)
                box(22, y + 6.5, 28, 3, 1.5).fill(Ink.muted)
            }
            poly([pt(87, 57), pt(101, 71)], closed: false)
                .stroke(Ink.solid, style: StrokeStyle(lineWidth: 6, lineCap: .round))
            Plate(shape: circle(74, 42, 20), outline: Ink.line)
            poly([pt(68, 36), pt(80, 48)], closed: false).stroke(Ink.solid, style: StrokeStyle(lineWidth: 2, lineCap: .round))
            poly([pt(80, 36), pt(68, 48)], closed: false).stroke(Ink.solid, style: StrokeStyle(lineWidth: 2, lineCap: .round))
        }
    }
}

/// Cards falling into a funnel; one comes out accepted.
private struct TriageArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            Plate(shape: box(26, 2, 16, 11, 3))
            Plate(shape: box(62, 6, 16, 11, 3))
            box(44, 10, 16, 11, 3).fill(Ink.solid)
            Plate(shape: poly([pt(16, 30), pt(88, 30), pt(60, 56), pt(60, 70), pt(44, 70), pt(44, 56)]), outline: Ink.line)
            Plate(shape: Lines { $0.addEllipse(in: CGRect(x: 16, y: 24, width: 72, height: 12)) })
            poly([pt(52, 70), pt(52, 77)], closed: false).stroke(Ink.faint, style: Ink.dashed)
        }
    }
}

/// A ring of time-boxes: three done, the rest to come.
private struct CyclesArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            ForEach(0..<8, id: \.self) { i in
                let start = -90.0 + Double(i) * 45 + 5
                Lines { p in
                    p.addArc(center: pt(40, 40), radius: 32, startAngle: .degrees(start), endAngle: .degrees(start + 35), clockwise: false)
                }
                .stroke(i < 3 ? Ink.solid : Ink.faint, style: StrokeStyle(lineWidth: i < 3 ? 4 : 1.5, lineCap: .round))
            }
            Plate(shape: circle(40, 40, 18))
            Lines { p in
                p.move(to: pt(40, 40))
                p.addArc(center: pt(40, 40), radius: 10, startAngle: .degrees(-90), endAngle: .degrees(45), clockwise: false)
                p.closeSubpath()
            }.fill(Ink.line)
            circle(40, 40, 10).stroke(Ink.line, style: Ink.stroke)
        }
    }
}

/// A box with a flag planted on top.
private struct ProjectsArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            Plate(shape: poly([pt(16, 38), pt(44, 52), pt(44, 78), pt(16, 64)]))
            Plate(shape: poly([pt(44, 52), pt(72, 38), pt(72, 64), pt(44, 78)]), fill: Ink.muted.opacity(0.5))
            Plate(shape: poly([pt(44, 24), pt(72, 38), pt(44, 52), pt(16, 38)]), outline: Ink.line)
            poly([pt(44, 38), pt(44, 4)], closed: false).stroke(Ink.line, style: Ink.stroke)
            poly([pt(44, 4), pt(62, 9.5), pt(44, 15)]).fill(Ink.solid)
        }
    }
}

/// Three stacked layers, the top one with a selection marked.
private struct ViewsArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            Plate(shape: layer(y: 46))
            Plate(shape: layer(y: 27))
            Plate(shape: layer(y: 8), outline: Ink.line)
            poly([pt(48, 15), pt(64, 22), pt(48, 29), pt(32, 22)]).fill(Ink.solid)
        }
    }
    private func layer(y: CGFloat) -> Lines {
        poly([pt(48, y), pt(88, y + 14), pt(48, y + 28), pt(8, y + 14)])
    }
}

/// A target and the arrow that reached it.
private struct InitiativesArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            Plate(shape: circle(38, 44, 32))
            circle(38, 44, 21).stroke(Ink.faint, style: Ink.stroke)
            circle(38, 44, 11).stroke(Ink.line, style: Ink.stroke)
            circle(38, 44, 4.5).fill(Ink.solid)
            poly([pt(40, 42), pt(74, 8)], closed: false).stroke(Ink.line, style: Ink.stroke)
            poly([pt(70, 6), pt(76, 6), pt(76, 12)], closed: false).stroke(Ink.line, style: Ink.stroke)
            poly([pt(66, 10), pt(72, 10), pt(72, 16)], closed: false).stroke(Ink.faint, style: Ink.stroke)
        }
    }
}

/// A page with a folded corner over another page.
private struct DocumentsArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            Plate(shape: box(18, 2, 50, 64, 5))
            Plate(shape: poly([pt(4, 12), pt(42, 12), pt(54, 24), pt(54, 78), pt(4, 78)]), outline: Ink.line)
            poly([pt(42, 12), pt(42, 24), pt(54, 24)], closed: false).stroke(Ink.line, style: Ink.stroke)
            box(12, 32, 24, 4, 2).fill(Ink.solid)
            ForEach(Array([34, 28, 34, 18].enumerated()), id: \.offset) { i, w in
                box(12, CGFloat(43 + i * 8), CGFloat(w), 3, 1.5).fill(Ink.muted)
            }
        }
    }
}

/// A lens over lines of text.
private struct SearchArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            poly([pt(56, 56), pt(74, 74)], closed: false)
                .stroke(Ink.solid, style: StrokeStyle(lineWidth: 6, lineCap: .round))
            Plate(shape: circle(36, 36, 27), outline: Ink.line)
            box(22, 28, 28, 3, 1.5).fill(Ink.line)
            box(22, 36, 20, 3, 1.5).fill(Ink.muted)
            box(22, 44, 24, 3, 1.5).fill(Ink.muted)
        }
    }
}

/// A branch leaving the main line and waiting to come back.
private struct ReviewsArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            poly([pt(22, 12), pt(22, 70)], closed: false).stroke(Ink.faint, style: Ink.stroke)
            Lines { p in
                p.move(to: pt(22, 20))
                p.addCurve(to: pt(66, 40), control1: pt(22, 34), control2: pt(66, 26))
            }.stroke(Ink.line, style: Ink.stroke)
            Lines { p in
                p.move(to: pt(66, 40))
                p.addCurve(to: pt(22, 62), control1: pt(66, 54), control2: pt(22, 48))
            }.stroke(Ink.faint, style: Ink.dashed)
            Plate(shape: circle(22, 12, 6), outline: Ink.line)
            Plate(shape: circle(22, 70, 6))
            circle(66, 40, 8).fill(Ink.solid)
            poly([pt(62.5, 40), pt(65.2, 42.8), pt(69.8, 37.4)], closed: false)
                .stroke(Ink.base, style: StrokeStyle(lineWidth: 1.6, lineCap: .round, lineJoin: .round))
        }
    }
}

/// A status card with a trend line and its latest point.
private struct UpdatesArt: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            Plate(shape: box(4, 8, 96, 64, 9))
            box(14, 18, 26, 8, 4).fill(Ink.muted)
            poly([pt(14, 58), pt(32, 48), pt(48, 52), pt(66, 32), pt(84, 36)], closed: false)
                .stroke(Ink.line, style: Ink.stroke)
            circle(84, 36, 4.5).fill(Ink.solid)
        }
    }
}

/// A page's glyph on two stacked cards, for pages without their own drawing.
private struct GlyphArt: View {
    let glyph: String
    var body: some View {
        ZStack(alignment: .topLeading) {
            Plate(shape: box(16, 4, 58, 58, 13), style: Ink.dashed)
            Plate(shape: box(6, 16, 58, 58, 13), outline: Ink.line)
            Glyph(name: glyph, size: 26).foregroundStyle(Ink.solid)
                .frame(width: 58, height: 58).offset(x: 6, y: 16)
        }
    }
}
