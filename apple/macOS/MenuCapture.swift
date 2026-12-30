import AppKit
import TangentKit

/// Opens SwiftUI's `Menu` and `Picker` in Tangent's own panel, for every one of them at once.
///
/// Whatever its style, SwiftUI builds each as an `NSMenu`. Here the menu is taken at the moment it
/// is asked for, before AppKit opens anything, read into rows and shown as a `DesktopContextMenu`.
/// A chosen row is performed on the original item, so bindings, ticks and actions are the view's
/// own. Stopping a menu once AppKit announces it is too late: its window and its mouse loop stay.
///
/// There are two ways in:
/// - controls SwiftUI draws itself ask `NSMenu` to open at a rectangle (`takeRequests`);
/// - `.borderlessButton` menus and split buttons are AppKit buttons, taken at the click (`click`).
///
/// Left alone: the menu bar, right-click menus AppKit owns (spelling, Services), menus in system
/// panels (open, save, print, colours), and everything while VoiceOver runs. A menu this can't
/// read, or a system that asks in another way, gets the native menu.
@MainActor
enum MenuCapture {
    private static var installed = false
    /// Off lets menus open natively (`menus native on`, to compare).
    static var enabled = true

    static func install() {
        guard !installed else { return }
        installed = true
        takeRequests()
        takeKeyPresses()
    }

    /// Opens `menu` as a panel below `control` (on screen, y down). `false` leaves it to AppKit.
    private static func open(_ menu: NSMenu, below control: CGRect, in window: NSWindow) -> Bool {
        guard enabled, !NSWorkspace.shared.isVoiceOverEnabled, !isSystem(window) else { return false }
        // What AppKit tells a menu's owner around opening it: SwiftUI fills in the rows here.
        menu.delegate?.menuNeedsUpdate?(menu)
        guard let rows = NativeMenu.rows(menu) else { return false }
        menu.delegate?.menuWillOpen?(menu)
        DesktopContextMenu.shared.open(rows, below: control, in: window) { menu.delegate?.menuDidClose?(menu) }
        return true
    }

    private static func isSystem(_ w: NSWindow) -> Bool {
        w is NSSavePanel || w is NSColorPanel || w is NSFontPanel || String(describing: type(of: w)).contains("Print")
    }

    // MARK: AppKit buttons

    /// A press on a pull-down button or a split button's arrow. `true` when its panel opened.
    static func click(_ event: NSEvent) -> Bool {
        guard event.type == .leftMouseDown, !event.modifierFlags.contains(.control), let window = event.window,
              let frame = window.contentView?.superview ?? window.contentView else { return false }
        var view = frame.hitTest(event.locationInWindow)
        while let v = view {
            if let button = v as? NSControl, let cell = button.cell as? NSPopUpButtonCell { return open(cell, of: button) }
            if let split = v as? NSSegmentedControl {
                let last = split.segmentCount - 1
                guard last >= 0, split.isEnabled, let menu = split.menu(forSegment: last) else { return false }
                // The arrow is the last segment. AppKit doesn't say where it starts.
                guard last == 0 || split.convert(event.locationInWindow, from: nil).x > split.bounds.maxX - 24 else { return false }
                return open(menu, below: ScreenSpace.rect(of: split), in: window)
            }
            view = v.superview
        }
        return false
    }

    private static func open(_ cell: NSPopUpButtonCell, of button: NSControl) -> Bool {
        guard enabled, button.isEnabled, let window = button.window, let menu = cell.menu else { return false }
        // The menu of such a button stays empty until AppKit tells SwiftUI that it is about to show.
        let willShow = NSSelectorFromString("popUpButtonCell:willShowMenu:")
        if let owner = menu.delegate as? NSObject, owner.responds(to: willShow) { owner.perform(willShow, with: cell, with: menu) }
        return open(menu, below: ScreenSpace.rect(of: button), in: window)
    }

    /// Space on a focused pull-down button.
    private static func takeKeyPresses() {
        let sel = #selector(NSPopUpButtonCell.performClick(withFrame:in:))
        guard let method = class_getInstanceMethod(NSPopUpButtonCell.self, sel) else { return }
        typealias Call = @convention(c) (NSPopUpButtonCell, Selector, NSRect, NSView) -> Void
        let original = unsafeBitCast(method_getImplementation(method), to: Call.self)
        let ours: @convention(block) @MainActor (NSPopUpButtonCell, NSRect, NSView) -> Void = { cell, frame, view in
            if let button = view as? NSControl, open(cell, of: button) { return }
            original(cell, sel, frame, view)
        }
        method_setImplementation(method, imp_implementationWithBlock(ours))
    }

    // MARK: SwiftUI's own controls

    /// SwiftUI passes the control's rectangle through this AppKit call. It isn't public, so it is
    /// used only when it is there with exactly these arguments.
    private static func takeRequests() {
        let sel = NSSelectorFromString("_popUpMenuRelativeToRect:inView:width:flags:selectedItemIndexProvider:")
        guard let method = class_getInstanceMethod(NSMenu.self, sel), let types = method_getTypeEncoding(method),
              String(cString: types) == "v80@0:8{CGRect={CGPoint=dd}{CGSize=dd}}16@48d56Q64@?72" else { return }
        typealias Call = @convention(c) (NSMenu, Selector, NSRect, NSView?, Double, UInt, AnyObject?) -> Void
        let original = unsafeBitCast(method_getImplementation(method), to: Call.self)
        let ours: @convention(block) @MainActor (NSMenu, NSRect, NSView?, Double, UInt, AnyObject?) -> Void = { menu, rect, view, width, flags, provider in
            if let view, let window = view.window, open(menu, below: ScreenSpace.rect(of: view, control(rect, picker: flags & 1 != 0)), in: window) { return }
            original(menu, sel, rect, view, width, flags, provider)
        }
        method_setImplementation(method, imp_implementationWithBlock(ours))
    }

    /// SwiftUI shifts the rectangle so that a native menu's text lines up with the label's. This is
    /// the control itself again.
    private static func control(_ r: NSRect, picker: Bool) -> NSRect {
        picker ? r.offsetBy(dx: 12, dy: 0) : NSRect(x: r.minX + 5, y: r.minY + 3, width: r.width + 4, height: max(0, r.height - 6))
    }
}
