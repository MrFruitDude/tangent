import AppKit
import TangentKit

/// Automation verbs for launching a team server (`NewTeamWhere.swift`). They call the same model
/// methods as the sheet's rows and the connect link's alert; no browser opens while automated
/// (`openExternal` records the address instead).
///
///   new-team                      Settings › Teams' New team (the where choice when a launch host is known)
///   new-team-here                 the choice's "On this server": the New team form
///   new-team-own                  the choice's "On a server of its own": what it would open
///   connect-new-team              the connect screen's "Starting a new team?" choice
///   launch-link <tangent://…>     a link the Ready screen or a sign-in page hands over
///   launch-confirm                the link's "Add and sign in"
///   launch-state                  launch host, pending link and sign-in, last opened page
///   selfshot <png>                with a sheet or alert attached: the window with it drawn where
///                                 it sits (the other areas' selfshot draws the window alone)
extension Automation {
    func launchVerb(_ command: String, _ arg: String) async -> String? {
        let ui = LaunchUI.shared
        switch command {
        case "new-team":
            await ui.refresh(server: app.sync.config?.url)
            app.settingsCommand = .newTeam
            app.go(.settings(.teams))
            return "ok offered=\(ui.offered)"
        case "new-team-here":
            ui.newTeamHere = true
            return "ok"
        case "new-team-own":
            app.openLaunchWizard()
            return "ok opened=\(DevPrefsUI.shared.lastOpened?.absoluteString ?? "-")"
        case "connect-new-team":
            ui.connectChoiceOpen = true
            return "ok"
        case "launch-link":
            guard let url = URL(string: arg) else { return "error bad url" }
            app.handle(url)
            return "ok"
        case "launch-confirm":
            app.confirmLaunchSignIn()
            return "ok server=\(app.connectForm.server) opened=\(DevPrefsUI.shared.lastOpened?.absoluteString ?? "-")"
        case "selfshot":
            return Self.shotWithSheet(arg)
        case "launch-state":
            let pending = ui.pendingSignIn.map { "\($0.server.absoluteString)|\($0.method.rawValue)" } ?? "-"
            return "offered=\(ui.offered) wizard=\(ui.wizardURL.absoluteString) pending=\(pending) started=\(ui.startedSignIn?.server.absoluteString ?? "-") needsConnection=\(app.needsConnection) server=\(app.connectForm.server) opened=\(DevPrefsUI.shared.lastOpened?.absoluteString ?? "-")"
        default:
            return nil
        }
    }

    /// The largest window and its attached sheet, as one picture; `nil` (the usual selfshot)
    /// when no sheet is attached.
    static func shotWithSheet(_ path: String) -> String? {
        let windows = NSApp.windows.filter { $0.isVisible && $0.contentView != nil && $0.level == .normal && $0.sheetParent == nil }
        guard let win = windows.max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }),
              let sheet = win.attachedSheet, sheet.isVisible,
              let view = win.contentView?.superview ?? win.contentView,
              let sview = sheet.contentView?.superview ?? sheet.contentView,
              let base = view.bitmapImageRepForCachingDisplay(in: view.bounds),
              let top = sview.bitmapImageRepForCachingDisplay(in: sview.bounds) else { return nil }
        view.cacheDisplay(in: view.bounds, to: base)
        sview.cacheDisplay(in: sview.bounds, to: top)
        guard let out = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: base.pixelsWide, pixelsHigh: base.pixelsHigh, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
                                         isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return "error no bitmap" }
        // Establish the point scale before AppKit creates the Retina drawing context.
        out.size = view.bounds.size
        guard let ctx = NSGraphicsContext(bitmapImageRep: out) else { return "error no bitmap" }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = ctx
        base.draw(in: view.bounds)
        top.draw(in: NSRect(x: sheet.frame.minX - win.frame.minX, y: sheet.frame.minY - win.frame.minY, width: sheet.frame.width, height: sheet.frame.height))
        NSGraphicsContext.restoreGraphicsState()
        guard let png = out.representation(using: .png, properties: [:]) else { return "error encode" }
        do { try png.write(to: URL(fileURLWithPath: (path as NSString).expandingTildeInPath)) } catch { return "error \(error.localizedDescription)" }
        return "ok \(out.pixelsWide)x\(out.pixelsHigh) with sheet"
    }
}
