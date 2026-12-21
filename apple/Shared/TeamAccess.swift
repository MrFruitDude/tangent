import SwiftUI
import TangentKit

/// The small lock shown next to a private team's name (sidebar, Teams list).
struct PrivateTeamMark: View {
    var size: CGFloat = 9
    var body: some View {
        Image(systemName: "lock.fill").font(.system(size: size, weight: .semibold)).foregroundStyle(Color.cText3)
            .accessibilityLabel("Private team")
    }
}

/// Team settings › Access (TEAM-14): whether the team is private. Admins switch it; making a
/// team private first says how many outside assignees and subscribers it will drop, because the
/// server unassigns and unsubscribes everyone outside the team (`server/src/access.rs`).
struct TeamAccessSection: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        // Workspace admins and the team's owners (MEM-09).
        let admin = TeamRules.manages(ws, team: team.id) && team.isActive
        let confirming = app.teamPrivacyConfirm == team.id
        SettingsSection(title: "Access") {
            SettingsRow(label: "Private team",
                        detail: team.isPrivate
                            ? "Only members of this team see its issues, and only they can be assigned. Workspace admins see the team and can add people to it."
                            : "Everyone in the workspace except guests sees this team's issues.",
                        last: !confirming && admin) {
                Toggle("Private team", isOn: Binding(get: { team.isPrivate || confirming }, set: { on in
                    if on { app.teamPrivacyConfirm = team.id } else { TeamAccessSection.setPrivate(team.id, false, app) }
                }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!admin)
            }
            if confirming { confirmRow }
            if !admin {
                SettingsRow(label: team.isActive ? "Only team owners and workspace admins can make a team private or public."
                                    : "Restore the team to change who can see it.", last: true) { EmptyView() }
            }
        }
    }

    private var confirmRow: some View {
        let ws = app.workspace
        let members = Set(ws.teamMembers.values.filter { $0.teamId == team.id }.map(\.userId))
        let drop = MemberRules.droppedByPrivacy(team: team.id, issues: Array(ws.issues.values), subscriptions: Array(ws.subscriptions.values), members: members)
        return VStack(alignment: .leading, spacing: 10) {
            Text("Make \(team.name) private?").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text(Self.consequence(drop))
                .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                Spacer()
                BarButton(title: "Cancel") { app.teamPrivacyConfirm = nil }
                BarButton(title: "Make private", prominent: true) { Self.setPrivate(team.id, true, app) }
            }
        }
        .padding(14)
    }

    static func consequence(_ drop: (assignees: Int, subscribers: Int)) -> String {
        func n(_ count: Int, _ one: String, _ many: String) -> String { "\(count) \(count == 1 ? one : many)" }
        let base = "People outside the team stop seeing its issues."
        if drop.assignees == 0 && drop.subscribers == 0 { return base + " Nobody outside it is assigned or subscribed." }
        return base + " \(n(drop.assignees, "issue loses its outside assignee", "issues lose their outside assignee")), and \(n(drop.subscribers, "outside subscription is", "outside subscriptions are")) removed."
    }

    /// What the switch and the confirmation do (automation calls this too).
    static func setPrivate(_ teamId: String, _ on: Bool, _ app: AppModel) {
        app.teamPrivacyConfirm = nil
        app.workspace.updateTeam(teamId, ["private": .bool(on)])
    }
}
