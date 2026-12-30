import SwiftUI
import TangentKit

// Arranging a home: drag widgets, make them half or full width, take them off, add others. It is
// a draft until "Done", so nobody else watches the page move.

/// The bar on top while the page is being arranged.
struct HomeArrangeBar: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind

    var body: some View {
        let ui = HomePageUI.shared
        let ws = app.workspace
        HStack(spacing: 8) {
            Text("Customizing this page for everyone in \(home.teamId.flatMap { ws.teams[$0]?.name } ?? ws.info?.name ?? "the workspace")")
                .font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            Spacer(minLength: 12)
            BarButton(title: "Reset to default") { withAnimation(.easeOut(duration: 0.18)) { ui.draft = .standard } }.disabled(ui.draft.isStandard)
            BarButton(title: "Cancel") { ui.cancel() }.keyboardShortcut(.cancelAction)
            BarButton(title: "Done", prominent: true) { ui.save(ws) }.keyboardShortcut(.defaultAction)
        }
        .padding(.leading, Tokens.pageEdge).padding(.trailing, 10).frame(height: 48)
        .background(Color.cPanelRaised)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

struct HomeArranger: View {
    @Environment(\.accessibilityReduceMotion) private var still
    let home: HomeKind
    let narrow: Bool
    @State private var frames: [HomeWidgetKind: CGRect] = [:]
    @State private var held: HomeWidgetKind?
    @State private var pointer = CGPoint.zero
    /// The widget last swapped with: it swaps again only after the pointer has left it, or the
    /// two would trade places back and forth when they differ in size.
    @State private var passed: HomeWidgetKind?

    private nonisolated static let space = "home-arranger"

    var body: some View {
        let ui = HomePageUI.shared
        VStack(alignment: .leading, spacing: 28) {
            VStack(alignment: .leading, spacing: 12) {
                ForEach(ui.draft.rows(narrow: narrow), id: \.self) { row in
                    HStack(alignment: .top, spacing: 12) {
                        ForEach(row, id: \.self) { kind in
                            HomeArrangeTile(kind: kind, held: held == kind)
                                .onGeometryChange(for: CGRect.self) { $0.frame(in: .named(Self.space)) } action: { frames[kind] = $0 }
                                .gesture(drag(kind))
                        }
                    }
                }
            }
            .coordinateSpace(.named(Self.space))
            .overlay(alignment: .topLeading) {
                if let held {
                    HStack(spacing: 8) {
                        Glyph(name: held.glyph, size: 14).foregroundStyle(Color.cText2)
                        Text(held.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    }
                    .padding(.horizontal, 12).frame(height: 34)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorderStrong, lineWidth: 1))
                    .shadow(color: .black.opacity(0.14), radius: 10, y: 4)
                    .fixedSize()
                    .offset(x: pointer.x + 10, y: pointer.y + 8)
                    .allowsHitTesting(false)
                }
            }
            HomeWidgetGallery(home: home)
        }
    }

    private func drag(_ kind: HomeWidgetKind) -> some Gesture {
        DragGesture(minimumDistance: 4, coordinateSpace: .named(Self.space))
            .onChanged { v in
                if held == nil { held = kind; passed = nil }
                pointer = v.location
                let over = frames.first { $0.key != kind && $0.value.contains(v.location) }?.key
                guard let over, HomePageUI.shared.draft.width(over) != nil else { passed = nil; return }
                guard over != passed else { return }
                passed = over
                withAnimation(still ? nil : .easeOut(duration: 0.18)) { HomePageUI.shared.draft.move(kind, onto: over) }
            }
            .onEnded { _ in held = nil; passed = nil }
    }
}

/// A widget while the page is arranged: what it is and how to change it.
private struct HomeArrangeTile: View {
    let kind: HomeWidgetKind
    let held: Bool

    var body: some View {
        let ui = HomePageUI.shared
        let width = ui.draft.width(kind) ?? .full
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Image(systemName: "line.3.horizontal").font(.system(size: 11, weight: .medium)).foregroundStyle(Color.cText3)
                Text(kind.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                Spacer(minLength: 4)
                HStack(spacing: 2) {
                    size("Half", .half, width)
                    size("Full", .full, width)
                }
                .padding(2).background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 7))
                Button { change { $0.remove(kind) } } label: { Glyph(name: "x", size: 13).frame(width: 24, height: 24) }
                    .buttonStyle(GlyphButtonStyle()).help("Remove").accessibilityLabel("Remove \(kind.title)")
            }
            HomeWidgetPicture(kind: kind).frame(height: 52).frame(maxWidth: 260, alignment: .leading)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .opacity(held ? 0.35 : 1)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay {
            RoundedRectangle(cornerRadius: 9)
                .strokeBorder(held ? Color.cAccent : Color.cBorderStrong, style: StrokeStyle(lineWidth: 1, dash: held ? [4, 3] : []))
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .contain)
        .accessibilityLabel(kind.title)
        .accessibilityAction(named: "Move up") { change { $0.step(kind, by: -1) } }
        .accessibilityAction(named: "Move down") { change { $0.step(kind, by: 1) } }
        .contextMenu {
            Button("Move up") { change { $0.step(kind, by: -1) } }
            Button("Move down") { change { $0.step(kind, by: 1) } }
            Divider()
            Button("Remove", role: .destructive) { change { $0.remove(kind) } }
        }
    }

    private func size(_ title: String, _ size: HomeWidget.Width, _ now: HomeWidget.Width) -> some View {
        HomeSegment(title: title, on: size == now, says: "\(title) width") { change { $0.setWidth(kind, size) } }
    }

    private func change(_ body: (inout HomeLayout) -> Void) {
        withAnimation(.easeOut(duration: 0.18)) { body(&HomePageUI.shared.draft) }
    }
}

/// One choice of two in a small switch.
struct HomeSegment: View {
    let title: String
    let on: Bool
    let says: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title).font(.inter(12, .medium)).foregroundStyle(on ? Color.cText : Color.cText2).lineLimit(1).fixedSize()
                .padding(.horizontal, 8).padding(.vertical, 3)
                .background(on ? Color.cPanelRaised : .clear, in: RoundedRectangle(cornerRadius: 5))
                .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(on ? Color.cBorder : .clear, lineWidth: 1))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain).help(says).accessibilityLabel(says).accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// "Add widget": those that are not on the page, each with a picture and what it is for.
private struct HomeWidgetGallery: View {
    let home: HomeKind

    var body: some View {
        let missing = HomePageUI.shared.draft.missing
        VStack(alignment: .leading, spacing: 12) {
            Text("Add widget").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
            if missing.isEmpty {
                HomeEmpty("Every widget is on the page. Remove one to see it here.")
            } else {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 230), spacing: 12, alignment: .top)], alignment: .leading, spacing: 12) {
                    ForEach(missing, id: \.self) { HomeGalleryCard(kind: $0, team: home.teamId != nil) }
                }
            }
        }
    }
}

private struct HomeGalleryCard: View {
    let kind: HomeWidgetKind
    let team: Bool
    @State private var hover = false

    var body: some View {
        Button { withAnimation(.easeOut(duration: 0.18)) { HomePageUI.shared.draft.add(kind) } } label: {
            VStack(alignment: .leading, spacing: 10) {
                HomeWidgetPicture(kind: kind).frame(height: 52)
                HStack(spacing: 6) {
                    Text(kind.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Spacer(minLength: 0)
                    Glyph(name: "plus", size: 13).foregroundStyle(hover ? Color.cText : Color.cText3)
                }
                Text(kind.line(team: team)).font(.inter(12.5)).foregroundStyle(Color.cText2).multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(12).frame(maxWidth: .infinity, alignment: .topLeading)
            .background(hover ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorderStrong, style: StrokeStyle(lineWidth: 1, dash: [4, 3])))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }
        .accessibilityLabel("Add \(kind.title). \(kind.line(team: team))")
    }
}

/// A small drawing of a widget, in the colours it uses.
struct HomeWidgetPicture: View {
    let kind: HomeWidgetKind

    var body: some View {
        // Drawn off the main thread: it takes along what it needs.
        Canvas { @Sendable [kind, line = Color.cBorderStrong, ink = Color.cText3] c, size in
            func bar(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ color: Color, _ r: CGFloat = 2) {
                c.fill(Path(roundedRect: CGRect(x: x, y: y, width: w, height: h), cornerRadius: r), with: .color(color))
            }
            let w = size.width, h = size.height
            /// Three rows of something with a line of text each.
            func rows(_ mark: (CGFloat) -> Void, _ widths: [CGFloat] = [0.6, 0.45, 0.52]) {
                for (i, part) in widths.enumerated() {
                    let y = h * (CGFloat(i) + 0.5) / 3
                    mark(y)
                    bar(22, y - 2.5, (w - 22) * part, 5, line)
                }
            }
            switch kind {
            case .glance:
                for i in 0..<4 {
                    let x = w * CGFloat(i) / 4
                    bar(x, h * 0.2, w / 4 * 0.42, 16, ink, 3)
                    bar(x, h * 0.68, w / 4 * 0.7, 5, line)
                }
            case .activity:
                let heights: [CGFloat] = [0.3, 0.55, 0.4, 0.75, 0.5, 0.9, 0.65, 0.8, 0.45, 0.7]
                let step = w / CGFloat(heights.count)
                for (i, p) in heights.enumerated() {
                    let top = h * p, people = top * 0.35
                    bar(CGFloat(i) * step, h - people, step * 0.6, people, HomeInk.people, 1)
                    bar(CGFloat(i) * step, h - top, step * 0.6, top - people - 2, HomeInk.agents, 1)
                }
            case .contributions:
                for (i, p) in [CGFloat(0.95), 0.6, 0.35].enumerated() {
                    let y = h * (CGFloat(i) + 0.5) / 3 - 4
                    bar(0, y, w * p * 0.3, 8, HomeInk.people)
                    bar(w * p * 0.3 + 2, y, w * p * 0.7, 8, HomeInk.agents)
                }
            case .agents: rows { bar(0, $0 - 6, 12, 12, HomeInk.agents, 3.5) }
            case .projects:
                rows({ y in
                    let ring = Path { $0.addArc(center: CGPoint(x: 6, y: y), radius: 5, startAngle: .degrees(-90), endAngle: .degrees(150), clockwise: false) }
                    c.stroke(Path(ellipseIn: CGRect(x: 1, y: y - 5, width: 10, height: 10)), with: .color(line), lineWidth: 1.6)
                    c.stroke(ring, with: .color(ink), lineWidth: 1.6)
                })
            case .topics: rows({ bar(0, $0 - 4, 13, 8, ink, 4) }, [0.7, 0.5, 0.3])
            case .pinned:
                for i in 0..<4 { bar(CGFloat(i % 2) * (w / 2 + 3), CGFloat(i / 2) * (h / 2 + 2), w / 2 - 3, h / 2 - 4, line, 5) }
            case .documents: rows { bar(1, $0 - 6, 10, 12, ink, 2) }
            case .updates: rows({ c.stroke(Path(ellipseIn: CGRect(x: 1, y: $0 - 5, width: 10, height: 10)), with: .color(ink), lineWidth: 1.6) }, [0.8, 0.8, 0.5])
            }
        }
        .accessibilityHidden(true)
    }
}

extension HomeWidgetKind {
    var glyph: String {
        switch self {
        case .glance: "gauge"
        case .activity: "chart-no-axes-column"
        case .contributions: "users"
        case .agents: "ribbon.agents"
        case .projects: "box"
        case .topics: "flame"
        case .pinned: "pin"
        case .documents: "file-text"
        case .updates: "activity"
        }
    }
}
