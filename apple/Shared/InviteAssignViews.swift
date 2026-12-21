import SwiftUI
import TangentKit

/// Invite and assign (MEM-21): from the assignee or lead picker, invite someone by email and
/// give them the issue or the project lead at once. The invite brings the teams that let them
/// see the work; the server hands it over when they accept (`server/src/invite_assign.rs`).
@MainActor @Observable final class InviteAssignUI {
    static let shared = InviteAssignUI()

    enum Target: Hashable {
        case issues([String])
        case projectLead(String)
    }

    struct Request: Identifiable, Hashable {
        var target: Target
        var id: Target { target }
    }

    var request: Request?
    var email = ""
    var busy = false
    var error: String?
    /// The last invite's one-time link (shown when email is not configured on the server).
    var link: String?

    func start(_ target: Target) {
        email = ""; error = nil; link = nil
        request = Request(target: target)
    }

    static func mayInvite(_ app: AppModel) -> Bool {
        let ws = app.workspace
        return ws.me?.isAdmin == true || app.memberAdmin.permissions?.allowed["invite"] == true
    }

    func teams(_ app: AppModel) -> [String] {
        switch request?.target {
        case .issues(let ids): InviteAssign.teams(forIssues: ids, in: app.workspace)
        case .projectLead(let id): InviteAssign.teams(forProject: id, in: app.workspace)
        case nil: []
        }
    }

    /// Invite the address with the work's teams, then name them on the issue or project. An
    /// address that already belongs to someone in the workspace just assigns that person.
    func submit(_ app: AppModel) async -> Bool {
        let ws = app.workspace
        guard let target = request?.target else { return false }
        guard let address = InviteAssign.address(email) else { error = "Enter an email address."; return false }
        guard let config = app.sync.config else { error = "Not connected to a server."; return false }
        busy = true; error = nil
        defer { busy = false }
        if let user = ws.users.values.first(where: { $0.email?.lowercased() == address }) {
            assign(target, user: user.id, ws)
            request = nil
            return true
        }
        do {
            let result = try await Membership.invite(config, emails: [address], role: "member", teamIds: teams(app))
            if let skipped = result.skipped.first, skipped.reason != "already_invited" {
                error = "Couldn't invite \(address): \(InviteForm.reason(skipped.reason))."
                return false
            }
            link = result.invites.first?.link
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "Couldn't reach the server."
            return false
        }
        ws.lastError = nil
        switch target {
        case .issues(let ids): ws.assignPending(ids, email: address)
        case .projectLead(let id): ws.leadPending(id, email: address)
        }
        request = nil
        return true
    }

    private func assign(_ target: Target, user: String, _ ws: Workspace) {
        switch target {
        case .issues(let ids): ws.setAssignee(ids, user)
        case .projectLead(let id): ws.updateProject(id, ["lead_id": .string(user)])
        }
    }
}

/// The sheet the pickers open.
struct InviteAssignSheet: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        @Bindable var ui = InviteAssignUI.shared
        let ws = app.workspace
        let teams = ui.teams(app).compactMap { ws.teams[$0]?.name }
        VStack(alignment: .leading, spacing: 0) {
            Text("Invite and assign").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            Text(summary(ws)).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 4)
                .fixedSize(horizontal: false, vertical: true)
            TextField("name@company.com", text: $ui.email)
                .textFieldStyle(.plain).font(.inter(13.5))
                .padding(.horizontal, 10).frame(height: 34)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.top, 14)
                .onSubmit { Task { _ = await ui.submit(app) } }
                .accessibilityLabel("Email address")
            Text(teams.isEmpty ? "They join as a member." : "They join as a member of \(teams.joined(separator: ", ")).")
                .font(.inter(12)).foregroundStyle(Color.cText3).padding(.top, 8)
            if let e = ui.error {
                Text(e).font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.top, 8)
            }
            HStack {
                Spacer()
                Button("Cancel") { ui.request = nil }.keyboardShortcut(.cancelAction)
                Button(ui.busy ? "Inviting…" : "Invite and assign") { Task { _ = await ui.submit(app) } }
                    .keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent)
                    .disabled(ui.busy || InviteAssign.address(ui.email) == nil)
            }
            .padding(.top, 18)
        }
        .padding(22).frame(width: 420)
    }

    private func summary(_ ws: Workspace) -> String {
        switch InviteAssignUI.shared.request?.target {
        case .issues(let ids):
            let names = ids.compactMap { ws.issues[$0].map { ws.identifier($0) } }
            return "They get \(names.joined(separator: ", ")) as soon as they accept the invite. Until then the issue shows them as invited."
        case .projectLead(let id):
            return "They lead \(ws.projects[id]?.name ?? "the project") as soon as they accept the invite."
        case nil:
            return ""
        }
    }
}

/// Presents the sheet for one picker: only the picker whose target is open shows it.
struct InviteAssignPresenter: ViewModifier {
    let target: InviteAssignUI.Target?

    func body(content: Content) -> some View {
        @Bindable var ui = InviteAssignUI.shared
        content.sheet(item: Binding(get: { ui.request?.target == target && target != nil ? ui.request : nil },
                                    set: { if $0 == nil { ui.request = nil } })) { _ in InviteAssignSheet() }
    }
}

/// The chip label for someone invited who has not joined yet.
struct InvitedChipLabel: View {
    let email: String
    var body: some View {
        // The property column is narrow: show the name part of the address and keep the
        // whole address in the tooltip, so the chip never pushes the column wider.
        Image(systemName: "envelope").font(.system(size: 11)).foregroundStyle(Color.cText3)
        Text(email.split(separator: "@").first.map(String.init) ?? email)
            .lineLimit(1).truncationMode(.tail).frame(maxWidth: 90, alignment: .leading)
            .help(email)
        Text("Invited").font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
    }
}
