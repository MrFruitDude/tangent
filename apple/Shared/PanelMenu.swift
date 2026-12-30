import SwiftUI
import TangentKit

/// One row of an in-app menu. Build rows with the functions below:
///
///     PanelMenu {
///         PanelMenuItem.title("Fleet")
///         PanelMenuItem.row("Settings", glyph: "settings", shortcut: "G S") { app.go(.settings(.teams)) }
///         PanelMenuItem.row("Show done", checked: showDone) { showDone.toggle() }
///         PanelMenuItem.separator
///         PanelMenuItem.submenu("Switch workspace", glyph: "arrow-right-left") { accounts.map { … } }
///         PanelMenuItem.row("Delete…", destructive: true) { … }
///     } label: { Glyph(name: "ellipsis", size: 15) }
@MainActor
struct PanelMenuItem {
    enum Kind { case command, separator, title }
    enum Tick { case none, on, mixed }
    enum Icon {
        /// A Lucide or ribbon icon from the app's catalog, as `Glyph` names it.
        case glyph(String)
        case symbol(String)
        case image(PlatformImage, template: Bool)
        /// Anything 16 pt: an avatar, a team's mark, a status ring.
        case view(AnyView)
    }

    var kind = Kind.command
    var title = ""
    var subtitle: String?
    /// Quiet text on the right, such as a time.
    var detail: String?
    var icon: Icon?
    var shortcut: String?
    var tick = Tick.none
    var enabled = true
    var destructive = false
    /// Rows of the submenu, asked for each time it opens.
    var children: (@MainActor () -> [PanelMenuItem])?
    var action: @MainActor () -> Void = {}

    var choosable: Bool { kind == .command && enabled }

    static func row(_ title: String, glyph: String? = nil, icon: Icon? = nil, subtitle: String? = nil, detail: String? = nil, shortcut: String? = nil,
                    checked: Bool = false, enabled: Bool = true, destructive: Bool = false, action: @escaping @MainActor () -> Void) -> PanelMenuItem {
        PanelMenuItem(title: title, subtitle: subtitle, detail: detail, icon: icon ?? glyph.map(Icon.glyph), shortcut: shortcut, tick: checked ? .on : .none,
                      enabled: enabled, destructive: destructive, action: action)
    }

    static func submenu(_ title: String, glyph: String? = nil, icon: Icon? = nil, detail: String? = nil, enabled: Bool = true,
                        @PanelMenuBuilder rows: @escaping @MainActor () -> [PanelMenuItem]) -> PanelMenuItem {
        PanelMenuItem(title: title, detail: detail, icon: icon ?? glyph.map(Icon.glyph), enabled: enabled, children: rows)
    }

    static func title(_ text: String) -> PanelMenuItem { PanelMenuItem(kind: .title, title: text, enabled: false) }
    static var separator: PanelMenuItem { PanelMenuItem(kind: .separator, enabled: false) }

    /// No separator first, last, twice in a row or right under a title, whatever rows were left out.
    static func tidy(_ rows: [PanelMenuItem]) -> [PanelMenuItem] {
        var out: [PanelMenuItem] = []
        for r in rows where r.kind != .separator || out.last?.kind == .command { out.append(r) }
        if out.last?.kind == .separator { out.removeLast() }
        return out
    }
}

@resultBuilder @MainActor
enum PanelMenuBuilder {
    static func buildExpression(_ row: PanelMenuItem) -> [PanelMenuItem] { [row] }
    static func buildExpression(_ rows: [PanelMenuItem]) -> [PanelMenuItem] { rows }
    static func buildBlock(_ parts: [PanelMenuItem]...) -> [PanelMenuItem] { parts.flatMap { $0 } }
    static func buildOptional(_ part: [PanelMenuItem]?) -> [PanelMenuItem] { part ?? [] }
    static func buildEither(first: [PanelMenuItem]) -> [PanelMenuItem] { first }
    static func buildEither(second: [PanelMenuItem]) -> [PanelMenuItem] { second }
    static func buildArray(_ parts: [[PanelMenuItem]]) -> [PanelMenuItem] { parts.flatMap { $0 } }
}

/// A menu with explicit rows, for new code. SwiftUI's own `Menu` and `Picker` open in the same
/// panel (macOS/MenuCapture.swift), so existing ones need no change.
struct PanelMenu<Label: View>: View {
    @PanelMenuBuilder let rows: @MainActor () -> [PanelMenuItem]
    @ViewBuilder let label: () -> Label
    #if os(macOS)
    @State private var anchor = PanelAnchor()
    #endif

    var body: some View {
        #if os(macOS)
        Button { DesktopContextMenu.shared.open(rows(), from: anchor) } label: { label().contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .background(PanelAnchorView(anchor: anchor))
            .accessibilityHint("Opens a menu")
        #else
        Menu { PanelMenuRows(rows: PanelMenuItem.tidy(rows())) } label: { label() }
        #endif
    }
}

#if !os(macOS)
/// The same rows in the system's menu on iPhone.
private struct PanelMenuRows: View {
    let rows: [PanelMenuItem]
    var body: some View {
        ForEach(rows.indices, id: \.self) { i in
            let r = rows[i]
            switch r.kind {
            case .separator: Divider()
            case .title: Text(r.title)
            case .command:
                if let children = r.children {
                    Menu { AnyView(PanelMenuRows(rows: PanelMenuItem.tidy(children()))) } label: { face(r) }.disabled(!r.enabled)
                } else if r.tick != .none {
                    Toggle(isOn: Binding(get: { true }, set: { _ in r.action() })) { face(r) }.disabled(!r.enabled)
                } else {
                    Button(role: r.destructive ? .destructive : nil) { r.action() } label: { face(r) }.disabled(!r.enabled)
                }
            }
        }
    }

    @ViewBuilder private func face(_ r: PanelMenuItem) -> some View {
        Text(r.title)
        if let s = r.subtitle ?? r.detail { Text(s) }
        switch r.icon {
        case .glyph(let name): Image(name.hasPrefix("ribbon.") ? name : "lucide.\(name)")
        case .symbol(let name): Image(systemName: name)
        case .image(let image, let template): Image(uiImage: image).renderingMode(template ? .template : .original)
        case .view, nil: EmptyView()
        }
    }
}
#endif

// MARK: - Surface

/// The one look of everything that floats over a page: menus, pickers and popovers.
struct PanelSurface: ViewModifier {
    static let radius: CGFloat = 10
    /// Room around a panel in its window for the shadow.
    static let margin: CGFloat = 24
    @Environment(\.colorScheme) private var scheme

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: Self.radius, style: .continuous)
        content
            .clipShape(shape)
            .background {
                shape.fill(Color.cPanelRaised)
                    .shadow(color: .black.opacity(0.10), radius: 12, y: 5)
                    .shadow(color: .black.opacity(0.05), radius: 1.5, y: 1)
            }
            .overlay(shape.strokeBorder(scheme == .dark ? Color.cBorderStrong : Color.cBorder, lineWidth: Tokens.hairline).allowsHitTesting(false))
    }
}

extension View {
    func panelSurface() -> some View { modifier(PanelSurface()) }

    /// Tangent's popover: use it in place of `popover`. On the Mac the content opens on the same
    /// surface as every menu, below the control unless `edge` says otherwise, and a click outside
    /// or Escape closes it. `at` anchors it to a point of this view. On iPhone it is the system's.
    @ViewBuilder
    func panelPopover<Panel: View>(isPresented: Binding<Bool>, at point: UnitPoint? = nil, edge: Edge = .bottom,
                                   @ViewBuilder content: @escaping () -> Panel) -> some View {
        #if os(macOS)
        background {
            if isPresented.wrappedValue { PanelPopoverHost(isPresented: isPresented, point: point, edge: edge, panel: content) }
        }
        #else
        if let point { popover(isPresented: isPresented, attachmentAnchor: .point(point), arrowEdge: edge, content: content) }
        else { popover(isPresented: isPresented, arrowEdge: edge, content: content) }
        #endif
    }
}

extension EnvironmentValues {
    /// Closes the panel a view is shown in. `dismiss` there belongs to the window behind it.
    @Entry var closePanel: (@MainActor () -> Void)?
}
