import SwiftUI
import TangentKit

/// Handles `tangent://connect` links and asks before connecting. On macOS the links arrive
/// through `LinkDelegate` instead: `onOpenURL` there stops the first window from opening.
struct ConnectLinkHandler: ViewModifier {
    @Environment(AppModel.self) private var app

    func body(content: Content) -> some View {
        content
            #if os(iOS)
            .onOpenURL { app.handle($0) }
            #endif
            .alert("Connect to \(app.pendingConnection?.url.host() ?? "server")?",
                   isPresented: Binding(get: { app.pendingConnection != nil }, set: { if !$0 { app.pendingConnection = nil } })) {
                Button("Connect") { app.confirmPendingConnection() }
                Button("Cancel", role: .cancel) { app.pendingConnection = nil }
            } message: {
                Text(app.needsConnection
                     ? "Tangent will sign in to \(app.pendingConnection?.url.absoluteString ?? "")."
                     : "Tangent will disconnect from the current server and sign in to \(app.pendingConnection?.url.absoluteString ?? "").")
            }
            // A launched team's Ready screen: add its server next to the others and sign in.
            .alert("Add \(LaunchUI.shared.pendingSignIn?.server.host() ?? "server") to Tangent?",
                   isPresented: Binding(get: { LaunchUI.shared.pendingSignIn != nil }, set: { if !$0 { LaunchUI.shared.pendingSignIn = nil } })) {
                Button("Add and sign in") { app.confirmLaunchSignIn() }
                Button("Cancel", role: .cancel) { LaunchUI.shared.pendingSignIn = nil }
            } message: {
                Text(LaunchUI.shared.pendingSignIn?.method == .google
                     ? "Your browser opens its Google sign-in, then comes back here."
                     : "Sign in there with your email.")
            }
    }
}

extension View {
    func handlesConnectLinks() -> some View { modifier(ConnectLinkHandler()) }
}

#if os(macOS)
import AppKit

/// Receives `tangent://` links for the macOS app.
final class LinkDelegate: NSObject, NSApplicationDelegate {
    @MainActor static var model: AppModel?

    func application(_ application: NSApplication, open urls: [URL]) {
        MainActor.assumeIsolated {
            if BackgroundMode.shared.isActive { BackgroundMode.shared.open() }
            urls.forEach { Self.model?.handle($0) }
        }
    }
}
#endif
