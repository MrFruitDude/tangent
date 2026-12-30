import SwiftUI
import TangentKit

/// Settings › Members' administration state, kept on `AppModel` so automation and the command
/// menu ("Who are the admins?") can drive it.
@MainActor @Observable
final class MemberAdminModel {
    /// `nil`: every state.
    var state: MemberState? = .active
    /// Empty: every role.
    var roles: Set<String> = []
    var search = ""
    var selection: Set<String> = []
    var busy = false
    var error: String?
    var invites: [Membership.PendingInvite] = []
    var permissions: MemberAdminAPI.Permissions?
    /// SEC-15: why roles can't be changed here (role groups linked in SCIM), or nil.
    var rolesLocked: String?

    /// Forget everything from the previous person's session (invites, permissions, filters).
    func reset() {
        state = .active; roles = []; search = ""; selection = []; error = nil; invites = []; permissions = nil; rolesLocked = nil
    }

    func rows(_ app: AppModel) -> [MemberRow] {
        MemberRules.rows(users: Array(app.workspace.users.values), invites: invites, teams: teamKeys(app), meId: app.workspace.meId,
                         states: state.map { [$0] } ?? Set(MemberState.allCases), roles: roles, search: search)
    }

    func allRows(_ app: AppModel) -> [MemberRow] {
        MemberRules.rows(users: Array(app.workspace.users.values), invites: invites, teams: teamKeys(app), meId: app.workspace.meId)
    }

    func count(_ s: MemberState?, _ app: AppModel) -> Int {
        allRows(app).filter { s == nil || $0.state == s }.count
    }

    private func teamKeys(_ app: AppModel) -> [String: [String]] {
        let ws = app.workspace
        var out: [String: [String]] = [:]
        for m in ws.teamMembers.values { if let k = ws.teams[m.teamId]?.key { out[m.userId, default: []].append(k) } }
        return out.mapValues { $0.sorted() }
    }

    /// The active owners and admins, whatever the filters (what a guest's Members page lists).
    func adminRows(_ app: AppModel) -> [MemberRow] {
        MemberRules.rows(users: Array(app.workspace.users.values), invites: [], teams: teamKeys(app), meId: app.workspace.meId,
                         states: [.active], roles: ["owner", "admin"])
    }

    /// The command menu's "Who are the admins?": the active owners and admins.
    func showAdmins() {
        state = .active; roles = ["owner", "admin"]; search = ""; selection = []
    }

    func refresh(_ app: AppModel) async {
        guard let config = app.sync.config else { return }
        permissions = (try? await MemberAdminAPI.permissions(config)) ?? permissions
        if app.workspace.me?.isAdmin == true {
            invites = (try? await Membership.pendingInvites(config)) ?? invites
            if let identity = try? await IdentityAPI.load(config) { rolesLocked = IdentityRules.rolesLockedReason(identity) }
        }
    }

    /// Change role and/or active state for `ids` in one request (all or nothing on the server).
    @discardableResult
    func change(_ ids: Set<String>, role: String? = nil, active: Bool? = nil, _ app: AppModel) async -> Bool {
        guard let config = app.sync.config, !ids.isEmpty else { return false }
        let people = ids.filter { !$0.hasPrefix("invite:") }
        if let problem = MemberRules.leavesNoOne(allRows(app), changing: people, role: role, active: active) {
            error = problem; return false
        }
        busy = true; error = nil
        defer { busy = false }
        do {
            try await MemberAdminAPI.setRole(config, ids: Array(people), role: role, active: active)
            selection.subtract(ids)
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "Couldn't reach the server."
            return false
        }
    }

    func remove(_ id: String, _ app: AppModel) async {
        guard let config = app.sync.config else { return }
        do { try await MemberAdminAPI.remove(config, id: id); selection.remove(id) }
        catch { self.error = (error as? Membership.Failure)?.message ?? "Couldn't remove them." }
    }

    func revokeInvite(_ row: MemberRow, _ app: AppModel) async {
        guard let config = app.sync.config else { return }
        let id = String(row.id.dropFirst("invite:".count))
        do { try await Membership.revokeInvite(config, id: id); invites.removeAll { $0.id == id }; selection.remove(row.id) }
        catch { self.error = (error as? Membership.Failure)?.message ?? "Couldn't revoke the invite." }
    }

    func setPermission(_ key: String, _ level: String, _ app: AppModel) async {
        guard let config = app.sync.config else { return }
        do { permissions = try await MemberAdminAPI.setPermission(config, key: key, level: level) }
        catch { self.error = (error as? Membership.Failure)?.message ?? "Couldn't save the permission." }
    }
}

private let danger = Color(hexString: "#E5484D")

/// The member list: state tabs, role filter, search, rows with a role menu and actions, and a
/// bar for acting on several people at once. Everyone may read it; only admins change it.
struct MemberAdminSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var model = app.memberAdmin
        let me = app.workspace.me
        let admin = me?.isAdmin == true
        // Guests see only who the admins are (MEM-13, MEM-06).
        let full = MemberRules.seesFullMemberList(me)
        let rows = full ? model.rows(app) : model.adminRows(app)
        VStack(alignment: .leading, spacing: 0) {
            if full {
            HStack(spacing: 4) {
                stateTab(nil, "All")
                ForEach(MemberState.allCases, id: \.self) { s in stateTab(s, s.title) }
                Spacer(minLength: 8)
                roleMenu
                // Workspace exports are an owner's (MEM-07).
                if MemberRules.exportsWorkspace(me) { BarButton(title: "Export CSV", glyph: "download") { Task { await ExportUI.shared.exportTable(.members, app) } }.fixedSize() }
            }
            .padding(.bottom, 10)
            TextField("Search by name or email", text: $model.search)
                .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText)
                .padding(.horizontal, 9).frame(height: 30)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.bottom, 12)
            } else {
                Text("The owners and admins of this workspace. Ask one of them for access to another team.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.bottom, 12).fixedSize(horizontal: false, vertical: true)
            }
            if admin, let why = model.rolesLocked {
                HStack(alignment: .top, spacing: 6) {
                    Image(systemName: "lock").font(.system(size: 11)).foregroundStyle(Color.cText3).padding(.top, 2)
                    Text(why).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                }
                .padding(.bottom, 10)
                .accessibilityIdentifier("members-roles-locked")
            }
            if admin && !model.selection.isEmpty { BulkBar() .padding(.bottom, 10) }
            if let e = model.error {
                Text(e).font(.inter(12.5)).foregroundStyle(danger).padding(.bottom, 10)
            }
            VStack(spacing: 0) {
                if rows.isEmpty {
                    Text("Nobody matches these filters.").font(.inter(13)).foregroundStyle(Color.cText3)
                        .frame(maxWidth: .infinity, minHeight: 64)
                }
                ForEach(Array(rows.enumerated()), id: \.element.id) { i, row in
                    MemberAdminRow(row: row, last: i == rows.count - 1)
                }
            }
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.bottom, 32)
        }
        .task { await model.refresh(app) }
        .id("member-list")
    }

    private func stateTab(_ s: MemberState?, _ title: String) -> some View {
        let model = app.memberAdmin
        let on = model.state == s
        return Button { model.state = s; model.selection = [] } label: {
            HStack(spacing: 5) {
                Text(title)
                Text("\(model.count(s, app))").foregroundStyle(Color.cText3)
            }
            .font(.inter(12.5, .medium)).foregroundStyle(on ? Color.cText : Color.cText2)
            .padding(.horizontal, 9).frame(height: 26)
            .background(on ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).accessibilityAddTraits(on ? .isSelected : [])
    }

    private var roleMenu: some View {
        let model = app.memberAdmin
        let label = model.roles.isEmpty ? "All roles" : WorkspaceRole.allCases.filter { model.roles.contains($0.rawValue) }.map(\.title).joined(separator: ", ")
        return Menu {
            Button("All roles") { model.roles = [] }
            Divider()
            ForEach(WorkspaceRole.allCases, id: \.self) { r in
                Toggle(r.title, isOn: Binding(get: { model.roles.contains(r.rawValue) },
                                              set: { on in if on { model.roles.insert(r.rawValue) } else { model.roles.remove(r.rawValue) } }))
            }
        } label: {
            HStack(spacing: 5) {
                Text(label).lineLimit(1)
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
            }
            .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

private struct MemberAdminRow: View {
    @Environment(AppModel.self) private var app
    let row: MemberRow
    let last: Bool

    var body: some View {
        let model = app.memberAdmin
        let me = app.workspace.me
        let admin = me?.isAdmin == true
        let selected = model.selection.contains(row.id)
        HStack(spacing: 10) {
            if admin {
                Button { if selected { model.selection.remove(row.id) } else { model.selection.insert(row.id) } } label: {
                    Image(systemName: selected ? "checkmark.square.fill" : "square")
                        .font(.system(size: 13)).foregroundStyle(selected ? Color.cAccent : Color.cText3)
                }
                .buttonStyle(.plain).disabled(row.isMe || row.state == .pending)
                .opacity(row.isMe || row.state == .pending ? 0.3 : 1)
                .accessibilityLabel(selected ? "Deselect \(row.name)" : "Select \(row.name)")
            }
            if row.state == .pending {
                Circle().strokeBorder(Color.cText3, style: StrokeStyle(lineWidth: 1, dash: [2, 2])).frame(width: 24, height: 24)
                    .overlay(Image(systemName: "envelope").font(.system(size: 10)).foregroundStyle(Color.cText3))
                identity
            } else {
                // MEM-04: the avatar and name open the person's profile, suspended or not.
                Button { MemberProfile.open(row.id, app) } label: {
                    HStack(spacing: 10) {
                        Avatar(user: app.workspace.users[row.id], size: 24).opacity(row.state == .active ? 1 : 0.5)
                        identity
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Open \(row.name)'s profile")
                .accessibilityLabel("Open \(row.name)'s profile")
            }
            Spacer(minLength: 8)
            if !row.teams.isEmpty {
                Text(row.teams.joined(separator: ", ")).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                    .frame(maxWidth: 120, alignment: .trailing)
            }
            if row.state != .active {
                Text(row.state.title).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                    .padding(.horizontal, 7).frame(height: 20)
                    .background(Color.cPanel, in: Capsule())
                    .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
            }
            roleControl
            if admin { actions }
        }
        .padding(.horizontal, 14).frame(minHeight: 52)
        .background(selected ? Color.cSelected.opacity(0.6) : Color.clear)
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    private var identity: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(row.isMe ? "\(row.name) (you)" : row.name).font(.inter(13, .medium))
                .foregroundStyle(row.state == .active ? Color.cText : Color.cText2).lineLimit(1)
            if let e = row.email, e != row.name { Text(e).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
        }
    }

    @ViewBuilder private var roleControl: some View {
        let me = app.workspace.me
        let title = WorkspaceRole(rawValue: row.role)?.title ?? row.role.capitalized
        if MemberRules.canChange(actor: me, target: row), !row.isMe, let why = app.memberAdmin.rolesLocked {
            // SEC-15: the identity provider's role groups decide; the server refuses a change here.
            HStack(spacing: 4) {
                Text(title)
                Image(systemName: "lock").font(.system(size: 8, weight: .semibold))
            }
            .font(.inter(12.5, .medium)).foregroundStyle(Color.cText3)
            .help(why)
            .accessibilityLabel("Role of \(row.name): \(title). \(why)")
        } else if MemberRules.canChange(actor: me, target: row), !row.isMe {
            Menu {
                ForEach(MemberRules.assignableRoles(actor: me), id: \.self) { r in
                    Button { Task { await app.memberAdmin.change([row.id], role: r.rawValue, app) } } label: {
                        Text(r.title + (r.rawValue == row.role ? "  ✓" : ""))
                    }
                    .disabled(r.rawValue == row.role)
                }
            } label: {
                HStack(spacing: 4) {
                    Text(title)
                    Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
                }
                .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .accessibilityLabel("Role of \(row.name): \(title)")
        } else {
            Text(title).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(minWidth: 54, alignment: .trailing)
        }
    }

    @ViewBuilder private var actions: some View {
        let model = app.memberAdmin
        let can = MemberRules.canChange(actor: app.workspace.me, target: row)
        Menu {
            if row.state != .pending { Button("View profile") { MemberProfile.open(row.id, app) } }
            switch row.state {
            case .pending:
                Button("Revoke invite", role: .destructive) { Task { await model.revokeInvite(row, app) } }
            case .active:
                Button("Suspend") { Task { await model.change([row.id], active: false, app) } }.disabled(!can || row.isMe)
                Button("Remove from workspace", role: .destructive) { Task { await model.remove(row.id, app) } }.disabled(!can || row.isMe)
            case .suspended, .departed:
                Button("Reactivate") { Task { await model.change([row.id], active: true, app) } }.disabled(!can)
                if row.state == .suspended {
                    Button("Remove from workspace", role: .destructive) { Task { await model.remove(row.id, app) } }.disabled(!can)
                }
            }
        } label: {
            Image(systemName: "ellipsis").font(.system(size: 12, weight: .semibold)).foregroundStyle(Color.cText3).frame(width: 22, height: 22)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel("Actions for \(row.name)")
    }
}

/// Shown while people are selected: change their role, suspend or reactivate them together.
private struct BulkBar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = app.memberAdmin
        let ids = model.selection
        HStack(spacing: 10) {
            Text(ids.count == 1 ? "1 person selected" : "\(ids.count) people selected").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
            Spacer()
            Menu {
                ForEach(MemberRules.assignableRoles(actor: app.workspace.me), id: \.self) { r in
                    Button(r.title) { Task { await model.change(ids, role: r.rawValue, app) } }
                }
            } label: { Text("Change role").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2) }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .disabled(model.rolesLocked != nil).opacity(model.rolesLocked != nil ? 0.4 : 1)
            .help(model.rolesLocked ?? "")
            barButton("Suspend") { await model.change(ids, active: false, app) }
            barButton("Reactivate") { await model.change(ids, active: true, app) }
            barButton("Clear") { model.selection = [] }
        }
        .padding(.horizontal, 12).frame(height: 36)
        .background(Color.cSelected, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cAccent.opacity(0.35), lineWidth: 1))
        .disabled(model.busy)
    }

    private func barButton(_ title: String, _ action: @escaping () async -> Void) -> some View {
        Button { Task { await action() } } label: {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).padding(.horizontal, 6).frame(height: 24)
        }
        .buttonStyle(.plain)
    }
}

/// Who may do workspace-level things. Admins set invites, team creation, API keys and app installs; owners the rest.
struct WorkspacePermissionsSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = app.memberAdmin
        if let p = model.permissions, app.workspace.me?.isAdmin == true {
            SettingsSection(title: "Workspace permissions", detail: "The lowest role that may do each of these. Guests never can.") {
                ForEach(Array(p.keys.enumerated()), id: \.element.id) { i, k in
                    let editable = p.editable.contains(k.key)
                    SettingsRow(label: k.description, detail: editable ? nil : "Only owners change this.", last: i == p.keys.count - 1) {
                        Picker("", selection: Binding(get: { p.permissions[k.key] ?? "admin" }, set: { v in Task { await model.setPermission(k.key, v, app) } })) {
                            Text("Owners").tag("owner")
                            Text("Admins").tag("admin")
                            Text("Members").tag("member")
                        }
                        .labelsHidden().pickerStyle(.menu).fixedSize().disabled(!editable)
                    }
                }
            }
        }
    }
}

/// A person's profile (`Destination.user`): their assigned issues under a header. Suspended and
/// departed people keep theirs, viewable from
/// the Members page (MEM-04).
enum MemberProfile {
    @MainActor static func open(_ id: String, _ app: AppModel) {
        app.go(.user(id))
    }
}

/// The badge after a name on a profile: Suspended, Departed or Guest.
struct MemberStateBadge: View {
    @Environment(AppModel.self) private var app
    let userId: String

    var body: some View {
        if let badge = MemberRules.profileBadge(app.workspace.users[userId]) {
            Text(badge).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                .padding(.horizontal, 7).frame(height: 20)
                .background(Color.cPanel, in: Capsule())
                .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                .accessibilityIdentifier("profile-state-badge")
        }
    }
}

extension SettingsPage {
    /// The page's name for `MemberRules.maySeeSettings` (the case name; `team` for any team).
    var accessName: String {
        if case .team = self { return "team" }
        return String(describing: self)
    }

    /// The page `me` sees when asking for `page`: guests asking for a workspace page get their
    /// Preferences instead (MEM-13). While my own row is still loading the page asked for shows.
    @MainActor static func shown(_ page: SettingsPage, me: User?) -> SettingsPage {
        MemberRules.access(.settings, settingsPage: page.accessName, me: me) == .redirect ? .preferences : page
    }

    /// Where Settings opens for `me`.
    static func home(_ me: User?) -> SettingsPage { named(MemberRules.settingsHome(me)) ?? .preferences }

    static func named(_ name: String) -> SettingsPage? { LocationCodec.simplePages.first { $0.0 == name }?.1 }

    /// The page this one is reached from, for its breadcrumb: Teams for a team, Advanced for
    /// what only Advanced lists. Nil for an entry of the settings list.
    var parent: SettingsPage? {
        let listed = SettingsLayout.listed(accessName)
        return listed == SettingsLayout.drawn(accessName) ? nil : Self.named(listed)
    }
}
