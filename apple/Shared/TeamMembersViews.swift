import SwiftUI
import TangentKit

// Team membership, team owners and the team lifecycle (`TeamRules` in TangentKit,
// `server/src/teams.rs` on the server): the member list of a team (TEAM-26, MEM-09), its
// membership and configuration rules (MEM-10, MEM-11), adding people to several teams at once
// (MEM-23), retiring and deleting a team (TEAM-24, TEAM-25) and the team directory where people
// join and leave teams (TEAM-12, TEAM-15).

/// Screen state of the team pages: the member list's view options and selection, and the
/// confirmations in progress. Shared so the automation verbs drive the same state as the controls.
@MainActor @Observable final class TeamsUI {
    static let shared = TeamsUI()

    /// The team the member list below belongs to; switching teams resets the list.
    var listTeam: String?
    var sort: TeamMemberSort = .name
    var types: Set<TeamMemberType> = []
    var search = ""
    var columns: [TeamMemberColumn] = TeamMemberColumn.defaults
    /// Selected membership ids.
    var selection: Set<String> = []
    /// The Add people sheet, with what it starts with.
    var adding: AddPeopleRequest?
    /// A team waiting on the "join a private team" warning.
    var joinAsk: String?
    var retireAsk: String?
    var deleteAsk: String?

    func show(team: String) {
        guard listTeam != team else { return }
        listTeam = team
        sort = .name; types = []; search = ""; selection = []
    }

    func toggleColumn(_ c: TeamMemberColumn) {
        if columns.contains(c) { columns.removeAll { $0 == c } }
        else { columns = TeamMemberColumn.allCases.filter { columns.contains($0) || $0 == c } }
    }
}

struct AddPeopleRequest: Identifiable {
    let id = UUID()
    var teams: Set<String>
    var people: Set<String> = []
}

private let rowHeight: CGFloat = 44

// MARK: - Members of one team

struct TeamMembersSection: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        @Bindable var ui = TeamsUI.shared
        let ws = app.workspace
        let manages = TeamRules.manages(ws, team: team.id)
        let rows = TeamRules.memberRows(ws, team: team.id, sort: ui.sort, types: ui.types, search: ui.search)
        let total = ws.teamMembers.values.filter { $0.teamId == team.id }.count
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text("Members").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Text("\(total)").font(.inter(13, .medium)).foregroundStyle(Color.cText3)
                Spacer()
                if ws.me?.isAdmin == true { BarButton(title: "Export CSV", glyph: "download") { Task { await ExportUI.shared.exportTable(.teamMembers, team: team.key, app) } } }
                if TeamRules.mayAddOthers(ws, team: team) {
                    BarButton(title: "Add people", glyph: "plus") { ui.adding = AddPeopleRequest(teams: [team.id]) }
                }
            }
            Text(Self.policyLine(team, restricted: SubTeams.isRestricted(ws, team: team))).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 4)
                .fixedSize(horizontal: false, vertical: true)
            if TeamRules.managedByIdentityProvider(team) {
                // SEC-14: no Join, Leave, Add or Remove here; the directory group decides.
                HStack(spacing: 6) {
                    Image(systemName: "building.2").font(.system(size: 11)).foregroundStyle(Color.cText3)
                    Text("\(TeamRules.managedNote): members come from the group \(team.idpGroup ?? "").")
                        .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                }
                .padding(.top, 6)
                .accessibilityIdentifier("team-members-managed")
            }
            toolbar.padding(.top, 12)
            if manages && !ui.selection.isEmpty { TeamBulkBar(team: team).padding(.top, 10) }
            if let e = ws.lastError {
                HStack(spacing: 8) {
                    Text(e).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    Spacer()
                    Button { ws.lastError = nil } label: { Image(systemName: "xmark").font(.system(size: 10, weight: .medium)).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain).accessibilityLabel("Dismiss")
                }
                .padding(.top, 10)
            }
            VStack(spacing: 0) {
                header(rows: rows, manages: manages)
                if rows.isEmpty {
                    Text("Nobody matches these filters.").font(.inter(13)).foregroundStyle(Color.cText3)
                        .frame(maxWidth: .infinity, minHeight: 64)
                }
                ForEach(Array(rows.enumerated()), id: \.element.id) { i, row in
                    TeamMemberRowView(team: team, row: row, manages: manages, last: i == rows.count - 1)
                }
            }
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.top, 10)
        }
        .padding(.bottom, 32)
        .onAppear { ui.show(team: team.id) }
        .onChange(of: team.id) { _, id in ui.show(team: id) }
        .sheet(item: $ui.adding) { req in AddPeopleSheet(request: req) }
    }

    static func policyLine(_ team: Team, restricted: Bool) -> String {
        let join = restricted && team.joinPolicy != "invite" ? "Parent team members can join from the team directory."
            : team.isPrivate ? "Private team: people join when a team owner or admin adds them."
            : team.joinPolicy == "invite" ? "Invite only: people join when a team owner or admin adds them."
            : "Anyone in the workspace except guests can join."
        let manage = team.membersManage ? " Members can add and remove people too." : " Team owners and admins add and remove people."
        return join + manage
    }

    private var toolbar: some View {
        @Bindable var ui = TeamsUI.shared
        return HStack(spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundStyle(Color.cText3)
                TextField("Search members", text: $ui.search).textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText)
            }
            .padding(.horizontal, 9).frame(height: 28)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            typeMenu
            sortMenu
            columnsMenu
        }
    }

    private var typeMenu: some View {
        let ui = TeamsUI.shared
        let label = ui.types.isEmpty ? "All types" : TeamMemberType.allCases.filter { ui.types.contains($0) }.map(\.title).joined(separator: ", ")
        return Menu {
            Button("All types") { ui.types = [] }
            Divider()
            ForEach(TeamMemberType.allCases, id: \.self) { t in
                Toggle(t.title, isOn: Binding(get: { ui.types.contains(t) },
                                              set: { on in if on { ui.types.insert(t) } else { ui.types.remove(t) }; ui.selection = [] }))
            }
        } label: { menuLabel(label, icon: "line.3.horizontal.decrease") }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel("Filter by member type")
    }

    private var sortMenu: some View {
        let ui = TeamsUI.shared
        return Menu {
            Picker("Sort by", selection: Binding(get: { ui.sort }, set: { ui.sort = $0 })) {
                ForEach(TeamMemberSort.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .pickerStyle(.inline)
        } label: { menuLabel(ui.sort.title, icon: "arrow.up.arrow.down") }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel("Sort members")
    }

    private var columnsMenu: some View {
        let ui = TeamsUI.shared
        return Menu {
            ForEach(TeamMemberColumn.allCases, id: \.self) { c in
                Toggle(c.title, isOn: Binding(get: { ui.columns.contains(c) }, set: { _ in ui.toggleColumn(c) }))
            }
        } label: { menuLabel("Columns", icon: "rectangle.split.3x1") }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel("Choose columns")
    }

    private func menuLabel(_ title: String, icon: String) -> some View {
        HStack(spacing: 5) {
            Image(systemName: icon).font(.system(size: 10.5, weight: .medium))
            Text(title).lineLimit(1)
        }
        .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
        .padding(.horizontal, 9).frame(height: 28)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func header(rows: [TeamMemberRow], manages: Bool) -> some View {
        let ui = TeamsUI.shared
        let ids = Set(rows.filter { !$0.isMe }.map(\.id))
        let all = !ids.isEmpty && ids.isSubset(of: ui.selection)
        return HStack(spacing: 10) {
            if manages {
                Button { ui.selection = all ? [] : ids } label: {
                    Image(systemName: all ? "checkmark.square.fill" : "square").font(.system(size: 13))
                        .foregroundStyle(all ? Color.cAccent : Color.cText3)
                }
                .buttonStyle(.plain).accessibilityLabel(all ? "Deselect all" : "Select all")
            }
            Text("Name").frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 34)
            ForEach(ui.columns, id: \.self) { c in
                Text(c.title).frame(width: TeamMemberRowView.width(c), alignment: .leading)
            }
            Color.clear.frame(width: 22, height: 1)
        }
        .font(.inter(12, .medium)).foregroundStyle(Color.cText3)
        .padding(.horizontal, 14).frame(height: 34)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

private struct TeamMemberRowView: View {
    @Environment(AppModel.self) private var app
    let team: Team
    let row: TeamMemberRow
    let manages: Bool
    let last: Bool

    static func width(_ c: TeamMemberColumn) -> CGFloat {
        switch c {
        case .email: 168
        case .role: 64
        case .workspaceRole: 86
        case .joined: 58
        }
    }

    var body: some View {
        let ui = TeamsUI.shared
        let selected = ui.selection.contains(row.id)
        HStack(spacing: 10) {
            if manages {
                Button { if selected { ui.selection.remove(row.id) } else { ui.selection.insert(row.id) } } label: {
                    Image(systemName: selected ? "checkmark.square.fill" : "square")
                        .font(.system(size: 13)).foregroundStyle(selected ? Color.cAccent : Color.cText3)
                }
                .buttonStyle(.plain).disabled(row.isMe).opacity(row.isMe ? 0.3 : 1)
                .accessibilityLabel(selected ? "Deselect \(row.name)" : "Select \(row.name)")
            }
            HStack(spacing: 10) {
                Avatar(user: app.workspace.users[row.userId], size: 24)
                Text(row.isMe ? "\(row.name) (you)" : row.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            ForEach(ui.columns, id: \.self) { c in cell(c).frame(width: Self.width(c), alignment: .leading) }
            actions
        }
        .padding(.horizontal, 14).frame(height: rowHeight)
        .background(selected ? Color.cSelected.opacity(0.6) : Color.clear)
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    @ViewBuilder private func cell(_ c: TeamMemberColumn) -> some View {
        switch c {
        case .email:
            Text(row.email ?? "").font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1).truncationMode(.middle)
        case .role:
            if row.teamRole == "owner" {
                Text("Owner").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                    .padding(.horizontal, 7).frame(height: 20)
                    .background(Color.cPanel, in: Capsule())
                    .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
            } else {
                Text("Member").font(.inter(12.5)).foregroundStyle(Color.cText3)
            }
        case .workspaceRole:
            Text(WorkspaceRole(rawValue: row.workspaceRole)?.title ?? row.workspaceRole.capitalized)
                .font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
        case .joined:
            Text(DateText.short(row.joined)).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
        }
    }

    @ViewBuilder private var actions: some View {
        let ws = app.workspace
        let member = ws.teamMembers[row.id]
        let canOwn = manages && TeamRules.mayOwn(ws.users[row.userId])
        let canRemove = member.map { TeamRules.mayRemove(ws, team: team, member: $0) } ?? false
        if canOwn || canRemove {
            Menu {
                if canOwn {
                    if row.teamRole == "owner" {
                        Button("Make member") { ws.setTeamRole([row.id], owner: false) }
                    } else {
                        Button("Make team owner") { ws.setTeamRole([row.id], owner: true) }
                    }
                }
                if canRemove {
                    if row.isMe { Button("Leave team", role: .destructive) { ws.leaveTeam(team.id) } }
                    else { Button("Remove from team", role: .destructive) { ws.removeMemberships([row.id]) } }
                }
            } label: {
                Image(systemName: "ellipsis").font(.system(size: 12, weight: .semibold)).foregroundStyle(Color.cText3).frame(width: 22, height: 22)
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .accessibilityLabel("Actions for \(row.name)")
        } else {
            Color.clear.frame(width: 22, height: 22)
        }
    }
}

/// Shown while members are selected: make them owners or members, or remove them, together.
private struct TeamBulkBar: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ui = TeamsUI.shared
        let ws = app.workspace
        let promote = TeamRules.bulkTargets(ws, team: team, ids: ui.selection, action: .promote)
        let demote = TeamRules.bulkTargets(ws, team: team, ids: ui.selection, action: .demote)
        let remove = TeamRules.bulkTargets(ws, team: team, ids: ui.selection, action: .remove)
        HStack(spacing: 4) {
            Text(ui.selection.count == 1 ? "1 selected" : "\(ui.selection.count) selected").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
            Spacer()
            barButton("Make owner", promote.count) { ws.setTeamRole(promote.map(\.id), owner: true) }
            barButton("Make member", demote.count) { ws.setTeamRole(demote.map(\.id), owner: false) }
            barButton("Remove", remove.count) { ws.removeMemberships(remove.map(\.id)); ui.selection = [] }
            barButton("Clear", nil) { ui.selection = [] }
        }
        .padding(.horizontal, 12).frame(height: 36)
        .background(Color.cSelected, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cAccent.opacity(0.35), lineWidth: 1))
    }

    private func barButton(_ title: String, _ count: Int?, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 4) {
                Text(title)
                if let count, count > 0, count != TeamsUI.shared.selection.count { Text("\(count)").foregroundStyle(Color.cText3) }
            }
            .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).padding(.horizontal, 6).frame(height: 24)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).disabled(count == 0).opacity(count == 0 ? 0.4 : 1)
    }
}

// MARK: - Add people to one or several teams (MEM-23)

struct AddPeopleSheet: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State var request: AddPeopleRequest
    @State private var search = ""

    var body: some View {
        let ws = app.workspace
        let teams = ws.sortedTeams.filter { TeamRules.mayAddOthers(ws, team: $0) }
        let q = search.trimmingCharacters(in: .whitespaces).lowercased()
        let people = ws.users.values
            .filter { $0.kind == "person" && $0.active && $0.departedAt == nil }
            .filter { q.isEmpty || $0.name.lowercased().contains(q) || ($0.email?.lowercased().contains(q) ?? false) }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        let adds = request.teams.reduce(0) { n, t in n + request.people.filter { ws.membership(team: t, user: $0) == nil }.count }
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("Add people to teams").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                Button { dismiss() } label: { Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).keyboardShortcut(.cancelAction).accessibilityLabel("Close")
            }
            .padding(.bottom, 14)
            Text("Teams").font(.inter(12, .medium)).foregroundStyle(Color.cText3).padding(.bottom, 6)
            panel {
                ForEach(Array(teams.enumerated()), id: \.element.id) { i, t in
                    check(request.teams.contains(t.id), last: i == teams.count - 1) {
                        if request.teams.contains(t.id) { request.teams.remove(t.id) } else { request.teams.insert(t.id) }
                    } label: {
                        TeamBadge(team: t, size: 16)
                        Text(t.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        if t.isPrivate { PrivateTeamMark() }
                    }
                }
            }
            .frame(maxHeight: 150)
            Text("People").font(.inter(12, .medium)).foregroundStyle(Color.cText3).padding(.top, 16).padding(.bottom, 6)
            TextField("Search people", text: $search).textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText)
                .padding(.horizontal, 9).frame(height: 28)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.bottom, 8)
            panel {
                ForEach(Array(people.enumerated()), id: \.element.id) { i, u in
                    let inAll = !request.teams.isEmpty && request.teams.allSatisfy { ws.membership(team: $0, user: u.id) != nil }
                    check(request.people.contains(u.id), last: i == people.count - 1) {
                        if request.people.contains(u.id) { request.people.remove(u.id) } else { request.people.insert(u.id) }
                    } label: {
                        Avatar(user: u, size: 20)
                        Text(u.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        if u.isGuest { Text("Guest").font(.inter(12)).foregroundStyle(Color.cText3) }
                        Spacer(minLength: 6)
                        if inAll { Text("Already in").font(.inter(12)).foregroundStyle(Color.cText3) }
                    }
                }
            }
            .frame(maxHeight: 230)
            HStack(spacing: 8) {
                Text(adds == 0 ? "Pick people and teams" : adds == 1 ? "1 membership to add" : "\(adds) memberships to add")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3)
                Spacer()
                BarButton(title: "Cancel") { dismiss() }
                BarButton(title: "Add", prominent: true) {
                    ws.addMembers(Array(request.people).sorted(), to: Array(request.teams).sorted())
                    dismiss()
                }
                .disabled(adds == 0)
            }
            .padding(.top, 16)
        }
        .padding(20)
        .frame(minWidth: 420, idealWidth: 460)
        .background(Color.cPanelRaised)
    }

    private func panel<C: View>(@ViewBuilder _ content: () -> C) -> some View {
        ScrollView { VStack(spacing: 0) { content() } }
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func check<L: View>(_ on: Bool, last: Bool, action: @escaping () -> Void, @ViewBuilder label: () -> L) -> some View {
        Button(action: action) {
            HStack(spacing: 9) {
                Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 13))
                    .foregroundStyle(on ? Color.cAccent : Color.cText3)
                label()
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 10).frame(height: 34).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .overlay(alignment: .bottom) { if !last { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, 10) } }
    }
}

// MARK: - Membership and configuration rules (MEM-10, MEM-11)

struct TeamPolicySection: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let manages = TeamRules.manages(ws, team: team.id) && team.isActive
        let restricted = SubTeams.isRestricted(ws, team: team)
        SettingsSection(title: "Membership and permissions",
                        detail: "Team owners and workspace admins choose how people join and who may change this team.") {
            SettingsRow(label: "Who can join",
                        detail: restricted && team.joinPolicy != "invite" ? "Parent team members can join from the team directory."
                            : team.isPrivate ? "Private teams are invite only." : team.joinPolicy == "invite"
                            ? "People join when a team owner or admin adds them." : "Anyone in the workspace except guests can join from the team directory.") {
                Picker("", selection: Binding(get: { team.isPrivate && !restricted ? "invite" : team.joinPolicy },
                                              set: { ws.updateTeam(team.id, ["join_policy": .string($0)]) })) {
                    Text(restricted ? "Parent team members" : "Anyone").tag("open")
                    Text("Invite only").tag("invite")
                }
                .labelsHidden().pickerStyle(.menu).fixedSize().disabled(!manages || (team.isPrivate && !restricted))
            }
            SettingsRow(label: "Members can add and remove people",
                        detail: team.membersManage ? "Members add and remove people, but not team owners. Only owners and admins add guests."
                            : "Only team owners and admins change who is in the team. Members can always leave.") {
                Toggle("Members can add and remove people", isOn: Binding(get: { team.membersManage }, set: { ws.updateTeam(team.id, ["members_manage": .bool($0)]) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!manages)
            }
            // Who edits each area of the team, and who shares its issues (IssueSharingViews.swift).
            TeamPermissionRows(team: team, manages: manages)
            TeamAutomationRules(team: team, manages: manages, last: manages)  // AutomationSettings.swift (MEM-12)
            if !manages {
                SettingsRow(label: "Only team owners and workspace admins can change these.", last: true) { EmptyView() }
            }
        }
        .id("membership")
    }
}

// MARK: - Retire and delete (TEAM-24, TEAM-25)

/// At the top of a team's settings: retired, deleted, or settings locked to owners.
struct TeamStatusBanner: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let manages = TeamRules.manages(ws, team: team.id)
        if let deleted = team.deletedAt {
            banner("In Recently deleted since \(DateText.short(deleted)). The team and its issues are removed for good on \(TeamRules.purgeDate(team).map(DateText.short) ?? "")." ,
                   action: manages ? ("Restore", { ws.setTeamDeleted(team.id, false) }) : nil)
        } else if let retired = team.retiredAt {
            banner("Retired on \(DateText.short(retired)). The team is read-only and hidden from the sidebar.",
                   action: manages ? ("Restore", { ws.setTeamRetired(team.id, false) }) : nil)
        } else if !manages, case let kept = TeamArea.allCases.filter({ $0.ownerOnly(team) }), !kept.isEmpty {
            banner("Only team owners and workspace admins can change this team's \(ListFormatter.localizedString(byJoining: kept.map { $0.title.lowercased() })).", action: nil)
        }
    }

    private func banner(_ text: String, action: (String, () -> Void)?) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "info.circle").font(.system(size: 13)).foregroundStyle(Color.cText3)
            Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            if let action { BarButton(title: action.0, action: action.1) }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .padding(.bottom, 24)
    }
}

struct TeamLifecycleSection: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let ui = TeamsUI.shared
        if TeamRules.manages(ws, team: team.id) && team.deletedAt == nil {
            SettingsSection(title: "Retire or delete") {
                if team.retiredAt != nil {
                    SettingsRow(label: "Restore team", detail: "Bring the team back to the sidebar and make it editable again.") {
                        BarButton(title: "Restore") { ws.setTeamRetired(team.id, false) }
                    }
                } else {
                    SettingsRow(label: "Retire team",
                                detail: "Freeze the team as read-only and take it out of everyone's sidebar. Its issues stay searchable. You can restore it any time.",
                                last: false) {
                        BarButton(title: "Retire…") { ui.retireAsk = team.id; ui.deleteAsk = nil }
                    }
                    if ui.retireAsk == team.id { retireConfirm }
                }
                SettingsRow(label: "Delete team",
                            detail: "Moves the team and its issues to Recently deleted. Admins and team owners can restore them for \(TeamRules.purgeDays) days; then they are removed for good.",
                            last: ui.deleteAsk != team.id) {
                    BarButton(title: "Delete…") { ui.deleteAsk = team.id; ui.retireAsk = nil }
                }
                if ui.deleteAsk == team.id { deleteConfirm }
            }
            .id("lifecycle")
        }
    }

    private var retireConfirm: some View {
        let ws = app.workspace
        let open = TeamRules.openIssues(ws, team: team.id).count
        let ui = TeamsUI.shared
        return confirm(title: "Retire \(team.name)?",
                       text: open == 0 ? "Nobody can change the team or its issues until it is restored."
                            : "\(open) open \(open == 1 ? "issue is" : "issues are") left. Close, cancel or move them first, or cancel them all now and retire.") {
            BarButton(title: "Cancel") { ui.retireAsk = nil }
            if open == 0 {
                BarButton(title: "Retire", prominent: true) { ws.setTeamRetired(team.id, true); ui.retireAsk = nil }
            } else {
                BarButton(title: "Cancel \(open) and retire", prominent: true) {
                    ws.cancelOpenIssues(team: team.id)
                    ws.setTeamRetired(team.id, true)
                    ui.retireAsk = nil
                }
            }
        }
    }

    private var deleteConfirm: some View {
        let ws = app.workspace
        let issues = ws.issues.values.filter { $0.teamId == team.id }.count
        let ui = TeamsUI.shared
        return confirm(title: "Delete \(team.name)?",
                       text: "The team and its \(issues) \(issues == 1 ? "issue" : "issues") disappear for everyone and go to Recently deleted in Settings › Teams.") {
            BarButton(title: "Cancel") { ui.deleteAsk = nil }
            BarButton(title: "Delete team", prominent: true) {
                ws.setTeamDeleted(team.id, true)
                ui.deleteAsk = nil
                app.go(.settings(.teams))
            }
        }
    }

    private func confirm<B: View>(title: String, text: String, @ViewBuilder buttons: () -> B) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) { Spacer(); buttons() }
        }
        .padding(14)
        .background(Color.cPanel)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

// MARK: - The team directory: join, leave, retired and recently deleted (TEAM-12, TEAM-15)

struct TeamDirectory: View {
    @Environment(AppModel.self) private var app
    let open: (SettingsPage) -> Void

    var body: some View {
        let ws = app.workspace
        let teams = TeamRules.directory(ws)
        SettingsSection(title: "All teams", detail: "Each team has its own issues, workflow and cycles. Join a team to add it to your sidebar; view one to browse it without joining.") {
            ForEach(Array(teams.enumerated()), id: \.element.id) { i, t in
                DirectoryRow(team: t, last: i == teams.count - 1 && TeamsUI.shared.joinAsk != t.id, open: open)
                if TeamsUI.shared.joinAsk == t.id { joinWarning(t, last: i == teams.count - 1) }
            }
        }
        let retired = TeamRules.retired(ws)
        if !retired.isEmpty {
            SettingsSection(title: "Retired", detail: "Read-only teams, hidden from the sidebar.") {
                ForEach(Array(retired.enumerated()), id: \.element.id) { i, t in
                    lifecycleRow(t, note: "Retired \(t.retiredAt.map(DateText.short) ?? "")", last: i == retired.count - 1) {
                        ws.setTeamRetired(t.id, false)
                    }
                }
            }
        }
        let deleted = TeamRules.recentlyDeleted(ws)
        if !deleted.isEmpty {
            SettingsSection(title: "Recently deleted", detail: "Deleted teams and their issues can be restored for \(TeamRules.purgeDays) days.") {
                ForEach(Array(deleted.enumerated()), id: \.element.id) { i, t in
                    lifecycleRow(t, note: "Removed for good on \(TeamRules.purgeDate(t).map(DateText.short) ?? "")", last: i == deleted.count - 1) {
                        ws.setTeamDeleted(t.id, false)
                    }
                }
            }
        }
    }

    private func joinWarning(_ t: Team, last: Bool) -> some View {
        let ws = app.workspace
        return VStack(alignment: .leading, spacing: 10) {
            Text("Join \(t.name)?").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text("\(t.name) is a private team. As a workspace admin you can add yourself: you will see all of its issues and appear in its member list.")
                .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                Spacer()
                BarButton(title: "Cancel") { TeamsUI.shared.joinAsk = nil }
                BarButton(title: "Join team", prominent: true) { ws.joinTeam(t.id); TeamsUI.shared.joinAsk = nil }
            }
        }
        .padding(14).background(Color.cPanel)
        .overlay(alignment: .bottom) { if !last { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
    }

    private func lifecycleRow(_ t: Team, note: String, last: Bool, restore: @escaping () -> Void) -> some View {
        let manages = TeamRules.manages(app.workspace, team: t.id)
        return HStack(spacing: 10) {
            TeamBadge(team: t).opacity(0.6)
            Text(t.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText2)
            Text(t.key).font(.inter(12.5)).foregroundStyle(Color.cText3)
            Spacer()
            Text(note).font(.inter(12.5)).foregroundStyle(Color.cText3)
            if manages { BarButton(title: "Restore", action: restore) }
        }
        .padding(.horizontal, 14).frame(height: SettingsMetrics.rowMinHeight)
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }
}

private struct DirectoryRow: View {
    @Environment(\.openDestination) private var openDestination
    @Environment(AppModel.self) private var app
    let team: Team
    let last: Bool
    let open: (SettingsPage) -> Void

    var body: some View {
        let ws = app.workspace
        let member = TeamRules.isMember(ws, team: team.id)
        // The number, also for a restricted sub-team I find without seeing who is in it.
        let members = TeamRules.memberCount(ws, team: team)
        HStack(spacing: 10) {
            Button { open(.team(team.id)) } label: {
                HStack(spacing: 10) {
                    TeamBadge(team: team)
                    Text(team.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                    Text(team.key).font(.inter(12.5)).foregroundStyle(Color.cText3)
                    if team.isPrivate { PrivateTeamMark() }
                    if let what = team.description { Text(what).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1).help(what).layoutPriority(-1) }
                    Spacer(minLength: 12)
                    Text(TeamCount.text(members: members, agents: ws.agents(inTeam: team.id).count)).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1).fixedSize()
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            trailing(member: member)
        }
        .padding(.horizontal, 14).frame(height: SettingsMetrics.rowMinHeight)
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    @ViewBuilder private func trailing(member: Bool) -> some View {
        let ws = app.workspace
        HStack(spacing: 6) {
            if TeamRules.managedByIdentityProvider(team) {
                // SEC-14: its members come from the identity provider; nobody joins or leaves here.
                if !member { small("View") { if let openDestination { openDestination(.team(team.id)) } else { app.go(.team(team.id)) } } }
                Text(member ? "Joined · \(TeamRules.managedNote)" : TeamRules.managedNote)
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1).fixedSize()
                    .help("This team's members come from the directory group \(team.idpGroup ?? ""). Change the group in your identity provider.")
                    .accessibilityIdentifier("team-managed-\(team.key)")
            } else if member {
                Text("Joined").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 52, alignment: .trailing)
                small("Leave") { ws.leaveTeam(team.id) }
            } else {
                // iOS pushes the team's issues; the Mac switches to them (and lists the team under Browsing).
                small("View") { if let openDestination { openDestination(.team(team.id)) } else { app.go(.team(team.id)) } }
                if TeamRules.mayJoin(ws, team: team) {
                    small("Join", prominent: true) {
                        if TeamRules.joinNeedsWarning(ws, team: team) { TeamsUI.shared.joinAsk = team.id } else { ws.joinTeam(team.id) }
                    }
                } else {
                    Text(team.joinPolicy == "invite" || team.isPrivate ? "Invite only" : "")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1).fixedSize().frame(minWidth: 58, alignment: .trailing)
                }
            }
        }
    }

    private func small(_ title: String, prominent: Bool = false, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(prominent ? Color.white : Color.cText2)
                .padding(.horizontal, 9).frame(minWidth: 52).frame(height: 24)
                .background(prominent ? Color.cAccent : Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(prominent ? Color.clear : Color.cBorder, lineWidth: 1))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(title) \(team.name)")
    }
}
