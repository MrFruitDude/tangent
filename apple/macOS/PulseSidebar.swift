import SwiftUI
import TangentKit

/// The update feed's sidebar row (INBOX-22): a badge for new updates for me since I last looked,
/// and a context menu choosing when the row shows (always, when badged, never).
struct PulseSidebarItem: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        SidebarItem(title: "Updates", glyph: Destination.pulse.glyph, selected: app.destination == .pulse, count: ws.pulseBadge()) { app.go(.pulse) }
            .contextMenu {
                ForEach(PulseSidebar.allCases, id: \.self) { s in
                    Button { ws.updatePulsePrefs { $0.sidebar = s } } label: {
                        if ws.pulsePrefs.sidebar == s { Label(s.title, systemImage: "checkmark") } else { Text(s.title) }
                    }
                }
            }
    }
}
