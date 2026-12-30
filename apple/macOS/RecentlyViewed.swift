import SwiftUI
import TangentKit

// The clock button beside back and forward, and its white list: what I opened on this Mac,
// newest first. The rows come from the replica in memory, so the list opens at once.

@MainActor @Observable
final class RecentlyViewedUI {
    static let shared = RecentlyViewedUI()
    fileprivate(set) var rows: [RecentRow] = []
    private(set) var open = false
    /// The row the arrow keys or the pointer are on.
    var selected: Int?
    /// The clock button, in window coordinates: the list hangs from it.
    var anchor = CGRect.zero

    func toggle(_ app: AppModel) {
        if open { close(); return }
        rows = app.workspace.recentRows()
        selected = nil
        open = true
    }

    func close() { open = false; rows = []; selected = nil }

    func choose(_ row: RecentRow, _ app: AppModel) {
        close()
        let id = row.place.target
        switch row.place.kind {
        case .issue: app.openInItsList(id)
        case .project: app.go(.project(id))
        case .initiative: app.go(.initiative(id))
        case .document: app.go(.document(id))
        case .cycle: app.go(.cycle(id))
        case .user: app.go(.user(id))
        case .team: app.go(.teamHome(id))
        }
    }

    /// Arrows, Return and Esc while the list is open. Any other key closes it and goes on.
    func key(_ code: UInt16, _ app: AppModel) -> Bool {
        switch code {
        case 53: close()
        case 125: if !rows.isEmpty { selected = min((selected ?? -1) + 1, rows.count - 1) }
        case 126: if !rows.isEmpty { selected = max((selected ?? rows.count) - 1, 0) }
        case 36, 76: if let i = selected, rows.indices.contains(i) { choose(rows[i], app) }
        default: close(); return false
        }
        return true
    }
}

struct RecentlyViewedButton: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = RecentlyViewedUI.shared
        StripButton(glyph: "clock", help: "Recently viewed") { ui.toggle(app) }
            .background(ui.open ? Color.cSidebarSelected : .clear, in: RoundedRectangle(cornerRadius: 6))
            .accessibilityLabel("Recently viewed")
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { ui.anchor = $0 }
    }
}

/// Over the whole window while the list is open: a click anywhere else closes it.
struct RecentlyViewedOverlay: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = RecentlyViewedUI.shared
        if ui.open {
            GeometryReader { window in
                ZStack(alignment: .topLeading) {
                    Color.clear.contentShape(Rectangle()).onTapGesture { ui.close() }
                    list(ui)
                        .frame(width: Self.width, alignment: .leading)
                        .panelSurface()
                        .offset(x: max(8, min(ui.anchor.minX - window.frame(in: .global).minX, window.size.width - Self.width - 8)),
                                y: ui.anchor.maxY - window.frame(in: .global).minY + 4)
                }
            }
            .onChange(of: app.accounts.activeId) { ui.close() }
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didResignActiveNotification)) { _ in ui.close() }
        }
    }

    private static let width: CGFloat = 340

    private func list(_ ui: RecentlyViewedUI) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Recently viewed").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                .padding(.horizontal, 8).frame(height: 26)
                .accessibilityAddTraits(.isHeader)
            if ui.rows.isEmpty {
                Text("Issues, projects and pages you open appear here.").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    .padding(.horizontal, 8).padding(.bottom, 8)
            }
            ForEach(Array(ui.rows.enumerated()), id: \.element.id) { i, row in
                Button { ui.choose(row, app) } label: {
                    HStack(spacing: 8) {
                        Text(row.tag).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1).truncationMode(.middle).frame(width: 62, alignment: .leading)
                        RecentIcon(place: row.place).frame(width: 16, height: 16)
                        Text(row.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 8).frame(height: 28)
                    .background(ui.selected == i ? Color.cMenuActive : .clear, in: RoundedRectangle(cornerRadius: 7))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .onHover { if $0 { ui.selected = i } }
                .accessibilityLabel("\(row.tag), \(row.title)")
            }
        }
        .padding(6)
    }
}

/// The icon a recently viewed thing has elsewhere: an issue's status, a project's or team's mark.
private struct RecentIcon: View {
    @Environment(AppModel.self) private var app
    let place: RecentPlace

    var body: some View {
        let ws = app.workspace, id = place.target
        switch place.kind {
        case .issue: StatusIcon(state: ws.issues[id].flatMap { ws.states[$0.stateId] })
        case .project: if let p = ws.projects[id] { ProjectIcon(project: p) }
        case .user: Avatar(user: ws.users[id], size: 15)
        case .team: if let t = ws.teams[id] { TeamIcon(team: t, size: 14) }
        case .initiative: Glyph(name: "target", size: 14).foregroundStyle(Color.cText2)
        case .cycle: Glyph(name: "ribbon.cycles", size: 14).foregroundStyle(Color.cText2)
        case .document: Glyph(name: "file-text", size: 14).foregroundStyle(Color.cText2)
        }
    }
}

extension Destination {
    /// What opening this place adds to "Recently viewed"; nil for lists and settings.
    var recentPlace: RecentPlace? {
        switch self {
        case .project(let id): RecentPlace(.project, id)
        case .initiative(let id): RecentPlace(.initiative, id)
        case .document(let id): RecentPlace(.document, id)
        case .cycle(let id): RecentPlace(.cycle, id)
        case .user(let id): RecentPlace(.user, id)
        case .teamHome(let id): RecentPlace(.team, id)
        default: nil
        }
    }
}
