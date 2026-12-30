import SwiftUI
import TangentKit

/// A team's mark: its icon on its color, or its first letter. Agents choose both over MCP
/// (server/src/mcp_teams.rs), people in the team's settings.
struct TeamIcon: View {
    let team: Team
    var size: CGFloat = 16

    /// The icons a team or a project can have: names in the app's own pack. The server offers agents
    /// the same for teams.
    static let icons = [
        "package", "refresh-cw", "monitor-smartphone", "puzzle", "zap", "rocket",
        "flag", "target", "star", "sparkles", "bot", "cpu",
        "server", "database", "cloud", "terminal", "git-branch", "layers",
        "hammer", "wrench", "settings", "bug", "flask-conical", "badge-check",
        "gauge", "shield", "lock", "key-round", "search", "inbox",
        "bell", "messages-square", "life-buoy", "users", "kanban", "map",
        "chart-no-axes-column", "trending-up", "megaphone", "send", "shopping-cart", "credit-card",
        "scale", "globe", "file-text", "book-open", "graduation-cap", "paintbrush",
        "camera", "music", "gamepad-2", "box", "flame", "leaf",
    ]

    var body: some View {
        let ink: Color = team.wantsDarkInk ? .black : .white
        RoundedRectangle(cornerRadius: size * 0.27)
            .fill(Color(hexString: team.color))
            .frame(width: size, height: size)
            .overlay {
                // Imported teams can carry another app's icon names.
                if let icon = team.icon, Self.icons.contains(icon) {
                    Glyph(name: icon, size: size * 0.7).foregroundStyle(ink)
                } else {
                    Text(String(team.name.prefix(1))).font(.inter(size * 0.6, .semibold)).foregroundStyle(ink)
                }
            }
            .accessibilityHidden(true)
    }
}

/// Picks an icon from the app's own pack and a color, for a project or a team.
struct IconPicker: View {
    let icon: String?
    let color: String
    let setIcon: (String?) -> Void
    let setColor: (String) -> Void

    static let colors = ["#6E79D6", "#4EA7FC", "#30A46C", "#26B5CE", "#F2994A", "#EB5757", "#BB87FC", "#F2C94C", "#8A8F98"]

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            LazyVGrid(columns: Array(repeating: GridItem(.fixed(28), spacing: 4), count: 9), spacing: 4) {
                ForEach(TeamIcon.icons, id: \.self) { name in
                    Button { setIcon(name) } label: {
                        Glyph(name: name, size: 16)
                            .foregroundStyle(icon == name ? Color.cText : Color.cText2)
                            .frame(width: 28, height: 28)
                            .background(icon == name ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help(Self.spoken(name)).accessibilityLabel(Self.spoken(name))
                }
            }
            HStack(spacing: 6) {
                ForEach(Self.colors, id: \.self) { c in
                    Button { setColor(c) } label: {
                        Circle().fill(Color(hexString: c)).frame(width: 16, height: 16)
                            .overlay(Circle().strokeBorder(Color.cText, lineWidth: color.caseInsensitiveCompare(c) == .orderedSame ? 1.5 : 0).padding(-3))
                    }
                    .buttonStyle(.plain).accessibilityLabel("Colour \(c)")
                }
            }
            .padding(.horizontal, 4)
            HStack {
                Spacer()
                if icon != nil { Button("Reset") { setIcon(nil) } }
            }
            .font(.inter(12.5))
        }
        .padding(12)
        .frame(width: 300)
    }

    /// `chart-no-axes-column` as words, without the pack's trailing numbers.
    private static func spoken(_ name: String) -> String {
        name.split(separator: "-").filter { Int($0) == nil }.joined(separator: " ")
    }
}

/// The team's icon in its settings; choosing it opens the picker.
struct TeamIconButton: View {
    @Environment(AppModel.self) private var app
    let team: Team
    @State private var open = false

    var body: some View {
        Button { open = true } label: {
            HStack(spacing: 6) {
                TeamIcon(team: team, size: 24)
                Glyph(name: "chevron-down", size: 12).foregroundStyle(Color.cText3)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Change the team's icon and color")
        .popover(isPresented: $open, arrowEdge: .bottom) {
            IconPicker(icon: team.icon, color: team.color) { icon in
                app.workspace.updateTeam(team.id, ["icon": icon.map { .string($0) } ?? .null])
            } setColor: { color in
                app.workspace.updateTeam(team.id, ["color": .string(color)])
            }
        }
    }
}

/// An agent that works in a team, and what it says it does there.
struct TeamAgentRow: View {
    let member: AgentInTeam

    var body: some View {
        HStack(spacing: 10) {
            AuthorAvatar(userId: member.agent.ownerId, agentId: member.agent.id, size: 22)
            AuthorName(userId: member.agent.ownerId, agentId: member.agent.id, size: 13.5).layoutPriority(1)
            if let role = member.role {
                Text(role).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1).help(role)
            }
        }
    }
}
