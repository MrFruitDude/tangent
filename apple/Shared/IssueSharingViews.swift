import SwiftUI
import TangentKit

/// Sharing single issues with people outside their team (TEAM-17, MEM-15; TangentKit
/// `IssueSharing.swift`, `server/src/issue_sharing.rs`): the banner at the top of an issue that
/// says whom it is shared with, the Share dialog (issue "…" menu, ⌘K "Share issue…"), and the
/// team settings rows for who may share and who edits each area of the team (MEM-11).
@MainActor @Observable final class IssueSharingUI {
    static let shared = IssueSharingUI()

    /// The issue whose Share dialog is open.
    var issueId: String?
    var picked: Set<String> = []
    var query = ""

    /// Open the Share dialog on an issue (opening the issue first when `app` is given).
    func open(_ id: String, app: AppModel? = nil) {
        if let app, app.openIssueId != id { app.open(id) }
        picked = []; query = ""
        issueId = id
    }

    func close() { issueId = nil; picked = []; query = "" }

    /// Share with the picked people; answers how many shares went out.
    @discardableResult
    func submit(_ ws: Workspace) -> Int {
        guard let id = issueId else { return 0 }
        ws.lastError = nil
        let n = ws.shareIssue(id, with: Array(picked).sorted())
        close()
        return n
    }
}

/// At the top of an issue: whom it is shared with, or that it was shared with me.
struct IssueSharingBar: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        if let issue = ws.issues[issueId] {
            let team = ws.teams[issue.teamId]
            if ws.isSharedWithMe(issueId) {
                banner(icon: "person.crop.circle.badge.checkmark",
                       text: "Shared with you from \(team?.name ?? "another team"). You can comment and change most details; its team, project and cycle stay with the team.",
                       action: nil)
            } else {
                let people = ws.sharedWith(issueId)
                if !people.isEmpty {
                    let names = people.compactMap { ws.users[$0.user]?.name }
                    let inherited = people.contains { $0.via != issueId }
                    banner(icon: "person.2",
                           text: "Shared with \(ListFormatter.localizedString(byJoining: names))\(inherited ? " through its parent issue" : "") outside \(team?.name ?? "the team").",
                           action: IssueSharingRules.mayShare(ws, issue: issue) ? ("Manage", { IssueSharingUI.shared.open(issueId) }) : nil)
                }
            }
        }
    }

    private func banner(icon: String, text: String, action: (String, () -> Void)?) -> some View {
        HStack(spacing: 9) {
            Image(systemName: icon).font(.system(size: 12.5)).foregroundStyle(Color.cText3)
            Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            if let action { BarButton(title: action.0, action: action.1) }
        }
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        .padding(.bottom, 14)
    }
}

/// The Share dialog, drawn over the open issue.
struct IssueShareDialog: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ui = IssueSharingUI.shared
        if ui.issueId == issueId, let issue = app.workspace.issues[issueId] {
            ZStack {
                Color.cScrim.ignoresSafeArea().onTapGesture { ui.close() }
                card(issue)
                    .frame(width: 460)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
                    .shadow(color: .black.opacity(0.18), radius: 18, y: 8)
                    .padding(.top, 70)
                    .frame(maxHeight: .infinity, alignment: .top)
            }
            #if os(macOS)
            .onExitCommand { ui.close() }
            #endif
        }
    }

    @ViewBuilder private func card(_ issue: Issue) -> some View {
        @Bindable var ui = IssueSharingUI.shared
        let ws = app.workspace
        let team = ws.teams[issue.teamId]
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text("Share \(ws.identifier(issue))").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                Button { ui.close() } label: { Image(systemName: "xmark").font(.system(size: 11, weight: .medium)).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).accessibilityLabel("Close")
            }
            Text("People outside \(team?.name ?? "the team") get this issue and its sub-issues. They can comment and change most details, but never see its team, project, cycle or milestone, and can't share it again.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 4)
            if let refusal = IssueSharingRules.refusal(ws, issue: issue) {
                Text(refusal).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true).padding(.top, 14)
                HStack { Spacer(); BarButton(title: "Close") { ui.close() } }.padding(.top, 16)
            } else {
                let shares = ws.sharedWith(issue.id)
                if !shares.isEmpty {
                    Text("Shared with").font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).padding(.top, 14).padding(.bottom, 4)
                    ForEach(shares, id: \.user) { s in
                        HStack(spacing: 9) {
                            Avatar(user: ws.users[s.user], size: 20)
                            Text(ws.users[s.user]?.name ?? "Someone").font(.inter(13)).foregroundStyle(Color.cText)
                            if ws.users[s.user]?.isGuest == true { tag("Guest") }
                            Spacer()
                            if s.via == issue.id, let share = ws.issueShares(of: issue.id).first(where: { $0.userId == s.user }) {
                                Button("Remove") { ws.unshareIssue([share.id]) }.buttonStyle(.plain)
                                    .font(.inter(12.5)).foregroundStyle(Color.cText2)
                            } else {
                                Text("Through \(ws.issues[s.via].map(ws.identifier) ?? "its parent")").font(.inter(12)).foregroundStyle(Color.cText3)
                            }
                        }
                        .frame(height: 30)
                    }
                }
                HStack(spacing: 6) {
                    Glyph(name: "search", size: 13).foregroundStyle(Color.cText3)
                    TextField("Add people outside the team", text: $ui.query).textFieldStyle(.plain).font(.inter(13))
                }
                .padding(.horizontal, 9).frame(height: 30)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.top, 14)
                let q = ui.query.trimmingCharacters(in: .whitespaces).lowercased()
                let people = IssueSharingRules.candidates(ws, issue: issue).filter { q.isEmpty || $0.name.lowercased().contains(q) || ($0.email?.lowercased().contains(q) ?? false) }
                ScrollView {
                    VStack(spacing: 0) {
                        if people.isEmpty {
                            Text(q.isEmpty ? "Everyone outside the team who can be added already has it." : "No one matches.")
                                .font(.inter(12.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 10)
                        }
                        ForEach(people, id: \.id) { u in
                            let on = ui.picked.contains(u.id)
                            Button { if on { ui.picked.remove(u.id) } else { ui.picked.insert(u.id) } } label: {
                                HStack(spacing: 9) {
                                    Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 13))
                                        .foregroundStyle(on ? Color.cAccent : Color.cText3)
                                    Avatar(user: u, size: 20)
                                    Text(u.name).font(.inter(13)).foregroundStyle(Color.cText)
                                    if u.isGuest { tag("Guest") }
                                    Spacer()
                                    if let e = u.email { Text(e).font(.inter(12)).foregroundStyle(Color.cText3) }
                                }
                                .frame(height: 30).contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                .frame(maxHeight: 190)
                .padding(.top, 6)
                HStack(spacing: 8) {
                    Spacer()
                    BarButton(title: "Cancel") { ui.close() }
                    BarButton(title: ui.picked.isEmpty ? "Share" : "Share with \(ui.picked.count)", prominent: true) { ui.submit(ws) }
                        .disabled(ui.picked.isEmpty)
                }
                .padding(.top, 14)
            }
        }
        .padding(18)
    }

    private func tag(_ text: String) -> some View {
        Text(text).font(.inter(11, .medium)).foregroundStyle(Color.cText3)
            .padding(.horizontal, 5).padding(.vertical, 1)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 4))
    }
}

// MARK: - Team settings: who edits each area, who shares (MEM-11, TEAM-17, MEM-15)

/// Rows of the team's "Membership and permissions" section: one owner-only choice per area of
/// the team's configuration, and who may share the team's issues with people outside it.
struct TeamPermissionRows: View {
    @Environment(AppModel.self) private var app
    let team: Team
    let manages: Bool

    var body: some View {
        let ws = app.workspace
        ForEach(TeamArea.allCases, id: \.self) { area in
            SettingsRow(label: area.title, detail: area.detail) {
                Picker("", selection: Binding(get: { area.ownerOnly(team) },
                                              set: { ws.updateTeam(team.id, [area.field: area.value(ownerOnly: $0)]) })) {
                    Text("All members").tag(false)
                    Text("Only team owners").tag(true)
                }
                .labelsHidden().pickerStyle(.menu).fixedSize().disabled(!manages)
            }
        }
        SettingsRow(label: "Issue sharing",
                    detail: team.isPrivate ? "Who may share single issues and their sub-issues with people outside this private team."
                        : "Who may share single issues and their sub-issues with guests who aren't in this team.") {
            Picker("", selection: Binding(get: { IssueSharingMode(rawValue: team.issueSharing) ?? .off },
                                          set: { ws.updateTeam(team.id, ["issue_sharing": .string($0.rawValue)]) })) {
                ForEach(IssueSharingMode.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .labelsHidden().pickerStyle(.menu).fixedSize().disabled(!manages)
        }
    }
}

/// A team that keeps its templates with owners (MEM-11): its project and page templates are
/// read-only for everyone else.
enum TemplateLock {
    @MainActor static func locked(_ ws: Workspace, team: String?) -> Bool {
        team.flatMap { ws.teams[$0] }.map { !TeamRules.mayEdit(ws, team: $0, area: .templates) } ?? false
    }
}
