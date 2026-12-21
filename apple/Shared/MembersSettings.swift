import SwiftUI
import TangentKit

/// The invite form's state, kept on `AppModel` so automation can drive it.
@MainActor @Observable
final class InviteForm {
    var emails = ""
    var role = "member"
    var teamIds: Set<String> = []
    var busy = false
    var error: String?
    /// The last send: who was invited (with their one-time links) and who was skipped.
    var result: Membership.InviteResult?
    var pending: [Membership.PendingInvite] = []

    var addresses: [String] { Membership.addresses(in: emails) }

    /// Forget the previous person's draft, results and invite links.
    func reset() { emails = ""; role = "member"; teamIds = []; error = nil; result = nil; pending = [] }

    func send(_ app: AppModel) async {
        guard let config = app.sync.config, !addresses.isEmpty else { return }
        busy = true; error = nil
        defer { busy = false }
        do {
            result = try await Membership.invite(config, emails: addresses, role: role, teamIds: Array(teamIds))
            emails = ""
            await refresh(app)
            await app.memberAdmin.refresh(app)
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "Couldn't reach the server."
        }
    }

    func refresh(_ app: AppModel) async {
        guard let config = app.sync.config, app.workspace.me?.isAdmin == true else { return }
        pending = (try? await Membership.pendingInvites(config)) ?? pending
    }

    func revoke(_ id: String, _ app: AppModel) async {
        guard let config = app.sync.config else { return }
        do { try await Membership.revokeInvite(config, id: id); pending.removeAll { $0.id == id } }
        catch { self.error = (error as? Membership.Failure)?.message ?? "Couldn't revoke the invite." }
    }

    static func reason(_ r: String) -> String {
        switch r {
        case "invalid_email": "not an email address"
        case "duplicate": "listed twice"
        case "already_a_user": "already a member"
        case "already_invited": "already invited"
        default: r
        }
    }
}

/// Settings › Members: the member list (`MemberAdmin.swift`), inviting people by email for those
/// the workspace lets invite, and workspace permissions for admins.
struct MembersSettings: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let mayInvite = ws.me?.isAdmin == true || app.memberAdmin.permissions?.allowed["invite"] == true
        VStack(alignment: .leading, spacing: 0) {
            // Guests see only who the admins are (MEM-13, MEM-06).
            Text(MemberRules.seesFullMemberList(ws.me) ? "Members" : "Workspace admins").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 24)
            MemberAdminSection()
            if mayInvite {
                InviteSection()
            } else if ws.me?.isGuest != true {
                Text("Only admins can invite people. Ask an admin for an invite link.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.bottom, 24)
            }
            WorkspacePermissionsSection().id("workspace-permissions")
        }
        .task { await app.inviteForm.refresh(app) }
    }
}

private struct InviteSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var form = app.inviteForm
        let ws = app.workspace
        SettingsSection(title: "Invite people", detail: "Each address gets an email with a link that's good for 7 days. Separate addresses with commas or new lines.") {
            VStack(alignment: .leading, spacing: 12) {
                TextField("Email addresses", text: $form.emails, axis: .vertical)
                    .lineLimit(2...5)
                    .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText)
                    .padding(9)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    #if os(iOS)
                    .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.emailAddress)
                    #endif
                HStack(spacing: 10) {
                    Text("Role").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    Picker("", selection: $form.role) {
                        Text("Member").tag("member")
                        if ws.me?.isAdmin == true { Text("Admin").tag("admin") }
                        Text("Guest").tag("guest")
                    }
                    .pickerStyle(.segmented).labelsHidden().fixedSize()
                }
                VStack(alignment: .leading, spacing: 6) {
                    Text("Join teams").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    FlowLayout(spacing: 6) {
                        ForEach(ws.sortedTeams) { t in
                            let on = form.teamIds.contains(t.id)
                            Button {
                                if on { form.teamIds.remove(t.id) } else { form.teamIds.insert(t.id) }
                            } label: {
                                HStack(spacing: 6) {
                                    TeamBadge(team: t, size: 14)
                                    Text(t.name)
                                    if on { Image(systemName: "checkmark").font(.system(size: 10, weight: .bold)) }
                                }
                                .font(.inter(12.5, .medium)).foregroundStyle(on ? Color.cText : Color.cText2)
                                .padding(.horizontal, 9).frame(height: 26)
                                .background(on ? Color.cSelected : Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(on ? Color.cAccent.opacity(0.5) : Color.cBorder, lineWidth: 1))
                            }
                            .buttonStyle(.plain).accessibilityAddTraits(on ? .isSelected : [])
                        }
                    }
                }
                HStack {
                    if let e = form.error { Text(e).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D")) }
                    Spacer()
                    let n = form.addresses.count
                    BarButton(title: n > 1 ? "Send \(n) invites" : "Send invite", prominent: true) { Task { await form.send(app) } }
                        .fixedSize().disabled(n == 0 || form.busy)
                }
                if let r = form.result { InviteResultView(result: r) }
            }
            .padding(14)
        }
    }
}

private struct InviteResultView: View {
    @Environment(AppModel.self) private var app
    let result: Membership.InviteResult

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(result.invites) { inv in
                HStack(spacing: 8) {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(Color(hexString: "#30A46C")).font(.system(size: 12))
                    Text(inv.email).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    Text(inv.emailSent == true ? "invited · email sent" : "invited · email not sent, share the link")
                        .font(.inter(12)).foregroundStyle(Color.cText3)
                    Spacer()
                    if let link = inv.link {
                        Button("Copy link") { app.copy(link) }.buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
                    }
                }
            }
            ForEach(result.skipped, id: \.self) { s in
                HStack(spacing: 8) {
                    Image(systemName: "minus.circle").foregroundStyle(Color.cText3).font(.system(size: 12))
                    Text(s.email).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    Text("skipped: \(InviteForm.reason(s.reason))").font(.inter(12)).foregroundStyle(Color.cText3)
                }
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
    }
}
