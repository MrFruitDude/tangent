#if DEBUG
import AppKit
import SwiftUI
import TangentKit

/// Menus, pickers and popovers (DesktopContextMenu.swift, MenuCapture.swift, PanelPopover.swift).
///
///     menus gallery            every state drawn in light and dark, beside live controls of each kind
///     menus hide               the gallery away
///     menus spots              the live controls: "name x y" (window points from the top left)
///     menus open <name>        click that control; answers as `menus info`
///     menus pick <title>       click that row of the front level
///     menus info               open panels: "WxH@x,y selected: rows" per level, then popovers
///     menus values             what the live controls have changed
///     menus shot <out.png>     the window with every open panel in its place (`selfshot` does this too)
///     menus native on|off      let AppKit draw menus again, to compare
///
/// `key down`, `key right`, `key enter`, `key esc` and letters reach an open menu as usual.
@MainActor
extension Automation {
    func menusVerb(_ command: String, _ arg: String) async -> String? {
        if command == "selfshot" { return DesktopContextMenu.active != nil || !PanelPopover.open.isEmpty ? Self.shotWithPanels(arg) : nil }
        guard command == "menus" else { return nil }
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        let rest = words.count > 1 ? words[1] : ""
        let gallery = MenuGalleryState.shared
        switch words.first ?? "" {
        case "gallery":
            gallery.shown = true
            try? await Task.sleep(for: .milliseconds(300))
            return "ok"
        case "hide":
            InAppPanels.closeAll()
            gallery.shown = false
            return "ok"
        case "spots":
            return gallery.spots.sorted { $0.value.minY < $1.value.minY }.map { "\($0.key) \(Int($0.value.midX)) \(Int($0.value.midY))" }.joined(separator: "\n")
        case "open":
            guard let r = gallery.spots[rest], let window = Self.mainWindow else { return "error no control '\(rest)'" }
            // A split button opens its menu from the arrow.
            let p = NSPoint(x: rest == "split" ? r.maxX - 10 : r.midX, y: window.frame.height - r.midY)
            InAppDrag.post(rest == "context" ? .rightMouseDown : .leftMouseDown, p, window)
            InAppDrag.post(rest == "context" ? .rightMouseUp : .leftMouseUp, p, window)
            try? await Task.sleep(for: .milliseconds(300))
            return Self.panelInfo()
        case "at":
            // `menus at <x> <y> [right]`: click a point of the real window (points from its top left).
            let n = rest.split(separator: " ")
            guard n.count >= 2, let x = Double(n[0]), let y = Double(n[1]), let window = Self.mainWindow else { return "error usage: menus at <x> <y> [right]" }
            let right = n.count > 2, p = NSPoint(x: x, y: window.frame.height - y)
            InAppPointer.driving = true
            InAppDrag.post(right ? .rightMouseDown : .leftMouseDown, p, window)
            InAppDrag.post(right ? .rightMouseUp : .leftMouseUp, p, window)
            try? await Task.sleep(for: .milliseconds(400))
            InAppPointer.driving = false
            return Self.panelInfo()
        case "pick":
            guard let panel = DesktopContextMenu.shared.panels.last, let window = Self.mainWindow else { return "error no menu" }
            guard let i = panel.items.firstIndex(where: { $0.title == rest }) else { return "error no row '\(rest)'" }
            let y = panel.frame.minY + panel.rowTop(i) + DesktopContextMenu.Panel.height(panel.items[i]) / 2
            guard panel.row(at: CGPoint(x: panel.frame.midX, y: y)) == i else { return "error '\(rest)' is scrolled away" }
            let p = window.convertPoint(fromScreen: ScreenSpace.flip(CGRect(x: panel.frame.midX, y: y, width: 0, height: 0)).origin)
            InAppDrag.post(.leftMouseDown, p, window)
            InAppDrag.post(.leftMouseUp, p, window)
            try? await Task.sleep(for: .milliseconds(200))
            return Self.panelInfo()
        case "info": return Self.panelInfo()
        case "values": return "\(gallery.last) sort=\(gallery.sort) done=\(gallery.showDone) text=\(gallery.text)"
        case "native":
            MenuCapture.enabled = rest != "on"
            return "ok"
        case "shot": return Self.shotWithPanels(rest)
        default: return "error usage: menus gallery|hide|spots|open|pick|info|values|shot|native"
        }
    }

    private static func panelInfo() -> String {
        let menus = DesktopContextMenu.shared.panels.map { p in
            let f = p.frame
            let rows = p.items.map { r in
                switch r.kind {
                case .separator: "-"
                case .title: "# \(r.title)"
                case .command: (r.tick == .on ? "*" : "") + r.title + (r.children == nil ? "" : " >") + (r.enabled ? "" : " (off)")
                }
            }
            return "\(Int(f.width))x\(Int(f.height))@\(Int(f.minX)),\(Int(f.minY)) \(p.selected.map { p.items[$0].title } ?? "-"): \(rows.joined(separator: "|"))"
        }
        let popovers = PanelPopover.open.map { p in
            let f = ScreenSpace.flip(p.window.frame).insetBy(dx: PanelSurface.margin, dy: PanelSurface.margin)
            return "popover \(Int(f.width))x\(Int(f.height))@\(Int(f.minX)),\(Int(f.minY)) key=\(p.window.isKeyWindow)"
        }
        return menus.isEmpty && popovers.isEmpty ? "closed" : (popovers + menus).joined(separator: "\n")
    }

    /// The main window, its sheet and every panel hanging from them, as one picture.
    static func shotWithPanels(_ path: String) -> String {
        guard !path.isEmpty, let main = mainWindow else { return "error usage: menus shot <out.png>" }
        func tree(_ w: NSWindow) -> [NSWindow] { [w] + (w.attachedSheet.map(tree) ?? []) + (w.childWindows ?? []).filter { $0.isVisible && $0 !== w.attachedSheet }.flatMap(tree) }
        let windows = tree(main)
        let all = windows.reduce(main.frame) { $0.union($1.frame) }
        let scale = main.backingScaleFactor
        guard let out = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(all.width * scale), pixelsHigh: Int(all.height * scale), bitsPerSample: 8,
                                         samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return "error no bitmap" }
        out.size = all.size
        guard let context = NSGraphicsContext(bitmapImageRep: out) else { return "error no bitmap" }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        for w in windows {
            guard let view = w.contentView?.superview ?? w.contentView, let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { continue }
            view.cacheDisplay(in: view.bounds, to: rep)
            rep.draw(in: NSRect(x: w.frame.minX - all.minX, y: w.frame.minY - all.minY, width: w.frame.width, height: w.frame.height),
                     from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: false, hints: nil)
        }
        NSGraphicsContext.restoreGraphicsState()
        guard let png = out.representation(using: .png, properties: [:]) else { return "error encode" }
        do { try png.write(to: URL(fileURLWithPath: (path as NSString).expandingTildeInPath)) } catch { return "error \(error.localizedDescription)" }
        return "ok \(out.pixelsWide)x\(out.pixelsHigh)"
    }
}

@MainActor @Observable
final class MenuGalleryState {
    static let shared = MenuGalleryState()
    var shown = false
    var spots: [String: CGRect] = [:]
    var last = "-"
    var sort = "Manual"
    var showDone = true
    var text = ""
    var popover = false
}

struct MenuGalleryHost: View {
    var body: some View {
        if MenuGalleryState.shared.shown {
            MenuGallery().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading).background(Color.cPanel).ignoresSafeArea()
        }
    }
}

private struct MenuGallery: View {
    @Bindable private var s = MenuGalleryState.shared

    var body: some View {
        HStack(alignment: .top, spacing: 28) {
            VStack(alignment: .leading, spacing: 14) {
                Text("Live controls").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                spot("plain") { Menu { rows } label: { RoundFace(glyph: "ellipsis") }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize() }
                spot("button") { Menu("Button menu") { rows }.menuStyle(.button).fixedSize() }
                spot("borderless") { Menu("Borderless menu") { rows }.menuStyle(.borderlessButton).fixedSize() }
                spot("split") { Menu("Split button") { rows } primaryAction: { s.last = "primary" }.fixedSize() }
                spot("picker") {
                    Picker("Sort", selection: $s.sort) { ForEach(["Manual", "Priority", "Created", "Updated"], id: \.self) { Text($0).tag($0) } }
                        .labelsHidden().pickerStyle(.menu).fixedSize()
                }
                spot("long") { Menu("200 agents") { ForEach(1..<201, id: \.self) { n in Button("Agent \(n)") { s.last = "agent \(n)" } } }.fixedSize() }
                spot("panel") { PanelMenu { Self.states { s.last = $0 } } label: { Text("PanelMenu").font(.inter(13, .medium)).foregroundStyle(Color.cText) } }
                spot("popover") {
                    Button("Popover") { s.popover.toggle() }
                        .panelPopover(isPresented: $s.popover) {
                            VStack(alignment: .leading, spacing: 10) {
                                TextField("Type here…", text: $s.text).textFieldStyle(.plain).font(.inter(13))
                                Toggle("Show done", isOn: $s.showDone).font(.inter(13))
                                Picker("Sort", selection: $s.sort) { ForEach(["Manual", "Priority"], id: \.self) { Text($0).tag($0) } }.fixedSize()
                            }
                            .padding(14).frame(width: 240)
                        }
                }
                spot("context") { Text("Right-click here").font(.inter(13)).foregroundStyle(Color.cText2).contextMenu { rows } }
                Spacer()
                HStack { Spacer(); spot("corner") { Menu("In the corner") { rows }.fixedSize() } }
            }
            .frame(width: 190)
            drawn(.light)
            drawn(.dark)
        }
        .padding(.top, 60).padding(.horizontal, 28).padding(.bottom, 24)
    }

    @ViewBuilder private var rows: some View {
        Button { s.last = "rename" } label: { Label("Rename…", systemImage: "pencil") }.keyboardShortcut("r", modifiers: [.command, .shift])
        Button("Copy link") { s.last = "copy" }
        Toggle("Show done", isOn: $s.showDone)
        Button("Not available") {}.disabled(true)
        Section("Sort by") {
            Picker("Sort", selection: $s.sort) { ForEach(["Manual", "Priority", "Created"], id: \.self) { Text($0).tag($0) } }.pickerStyle(.inline).labelsHidden()
        }
        Menu("Move to") { ForEach(["Backlog", "Todo", "Done"], id: \.self) { n in Button(n) { s.last = "move \(n)" } } }
        Divider()
        Button("Delete…", role: .destructive) { s.last = "delete" }
    }

    private func spot<V: View>(_ name: String, @ViewBuilder _ view: () -> V) -> some View {
        view().onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { s.spots[name] = $0 }
    }

    /// Every state a row has.
    static func states(_ did: @escaping @MainActor (String) -> Void) -> [PanelMenuItem] {
        [.title("Fleet"),
         .row("Preferences", glyph: "settings", shortcut: "⌘,") { did("preferences") },
         .row("Invite people", glyph: "users", subtitle: "They join as members") { did("invite") },
         .row("Under the pointer", glyph: "link", shortcut: "⇧⌘C") { did("pointer") },
         .row("Not available", glyph: "archive", shortcut: "E", enabled: false) {},
         .separator,
         .title("Recently viewed"),
         .row("Ribbon colours", icon: .view(AnyView(Circle().fill(Color.cAccent).frame(width: 10, height: 10))), detail: "2 h ago") { did("recent") },
         .row("Shown", checked: true) { did("shown") },
         PanelMenuItem(title: "Some of them", tick: .mixed, action: { did("some") }),
         .submenu("Switch workspace", glyph: "arrow-right-left") {
             PanelMenuItem.row("Fleet", checked: true) { did("fleet") }
             PanelMenuItem.row("Orchard") { did("orchard") }
         },
         .row("A title that is far too long for one line, so it ends in an ellipsis", glyph: "file-text") { did("long") },
         .separator,
         .row("Delete workspace…", glyph: "trash-2", destructive: true) { did("delete") }]
    }

    private func drawn(_ scheme: ColorScheme) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            panel(Self.states { _ in }, selected: 3)
            panel([.row("No icons", action: {}), .row("Two of them", action: {}), .row("Delete…", destructive: true, action: {})], selected: 2)
        }
        .padding(24)
        .background(Color.cPanel)
        .environment(\.colorScheme, scheme)
    }

    private func panel(_ rows: [PanelMenuItem], selected: Int) -> some View {
        let size = DesktopContextMenu.Panel.size(rows)
        return VStack(spacing: 0) {
            ForEach(rows.indices, id: \.self) { i in
                MenuRow(item: rows[i], selected: i == selected, hasIcons: rows.contains { $0.icon != nil }).frame(height: DesktopContextMenu.Panel.height(rows[i]))
            }
        }
        .padding(DesktopContextMenu.Panel.inset)
        .frame(width: min(size.width, 300), height: size.height)
        .panelSurface()
    }
}
#endif
