import SwiftUI
import TangentKit

/// Several workspaces on one device (TEAM-07, SEC-06). Each Tangent server is one workspace; the
/// app keeps an account per server (TangentKit `AccountBook`, tokens in the Keychain) and
/// switches between them from the workspace menu, the command menu or O then W, without
/// signing in again. The replica holds one workspace at a time: a switch loads the other
/// workspace from its server, so it waits until this one's edits have been sent.
extension AppModel {
    /// Open another account. False (with `accountNotice`) when edits are still waiting to send.
    @discardableResult
    func switchAccount(_ id: String) -> Bool {
        guard id != accounts.activeId || needsConnection else { return true }
        let pending = workspace.pendingCount
        if pending > 0, !needsConnection {
            accountNotice = "\(pending) \(pending == 1 ? "change is" : "changes are") still sending. Switch again once \(pending == 1 ? "it has" : "they have") reached the server."
            sync.flush()
            return false
        }
        // Its token is gone (SEC-06): the sign-in screen for that server, with a way back.
        if accounts.needsSignIn(id), let lost = accounts.accounts.first(where: { $0.id == id }) {
            let from = needsConnection ? addingAccountFrom : accounts.activeId
            if !needsConnection { releasePushRegistration() }
            sync.disconnect()
            resetAccountState()
            addingAccountFrom = from
            promptSignInAgain(lost)
            return false
        }
        guard let config = accounts.activate(id) else { accountNotice = "That account isn't signed in any more."; return false }
        if !needsConnection { releasePushRegistration() }
        sync.disconnect()
        resetAccountState()  // one tab on My issues, then that workspace's home (PREF-01)
        AccountUI.shared.reset()
        addingAccountFrom = nil
        sync.connect(config)
        needsConnection = false
        return true
    }

    /// "Add a workspace…": the sign-in screen, with a way back to this workspace.
    func startAddingAccount() {
        let pending = workspace.pendingCount
        guard pending == 0 else {
            accountNotice = "\(pending) \(pending == 1 ? "change is" : "changes are") still sending. Try again in a moment."
            sync.flush()
            return
        }
        addingAccountFrom = accounts.activeId
        signInAgainNotice = nil
        palette = nil
        releasePushRegistration()
        sync.disconnect()
        connectForm.reset()
        connectForm.server = ""
        needsConnection = true
    }

    func cancelAddingAccount() {
        guard let back = addingAccountFrom else { return }
        addingAccountFrom = nil
        switchAccount(back)
    }

    /// Keeps the open account's name, address and workspace up to date for the switcher, and
    /// the fiscal year for fuzzy dates. Runs when the replica changes.
    func noteAccountDetails() {
        let ws = workspace
        FuzzyDate.fiscalStartMonth = ws.info?.fiscalYearStartMonth ?? 1
        guard let id = accounts.activeId, let me = ws.me, let account = accounts.active else { return }
        let name = ws.info?.name
        guard account.userId != me.id || account.email != me.email || account.workspaceName != name || account.userName != me.name || account.logoUrl != ws.info?.logoUrl else { return }
        accounts.identify(id, userId: me.id, name: me.name, email: me.email, workspace: name, logoUrl: ws.info?.logoUrl)
    }
}

/// The command menu's switcher (O then W): every account, the open one ticked, then "Add a
/// workspace…".
extension AppModel {
    func switcherItems(_ query: String) -> [(id: String, title: String, subtitle: String, active: Bool, run: () -> Void)] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        var out = accounts.switcherRows
            .filter { q.isEmpty || $0.title.lowercased().contains(q) || $0.subtitle.lowercased().contains(q) }
            .map { row in (id: row.id, title: row.title, subtitle: row.subtitle, active: row.active, run: { [weak self] in _ = self?.switchAccount(row.id) }) }
        if q.isEmpty || "new team".contains(q) {
            out.append((id: "new-team", title: "New team…", subtitle: LaunchUI.shared.offered ? "On this server or a server of its own" : "In this workspace", active: false, run: { [weak self] in
                self?.settingsCommand = .newTeam; self?.go(.settings(.teams))
            }))
        }
        if q.isEmpty || "add a workspace".contains(q) {
            out.append((id: "add", title: "Add a workspace…", subtitle: "Sign in to another Tangent server", active: false, run: { [weak self] in self?.startAddingAccount() }))
        }
        return out
    }
}

/// "Back to <workspace>" on the sign-in screen while adding another workspace.
struct AddingAccountBar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        if let from = app.addingAccountFrom, let account = app.accounts.accounts.first(where: { $0.id == from }) {
            Button { app.cancelAddingAccount() } label: {
                HStack(spacing: 6) {
                    Glyph(name: "chevron-left", size: 13)
                    Text("Back to \(account.title)").font(.inter(13, .medium))
                }
                .foregroundStyle(Color.cText2)
            }
            .buttonStyle(.plain)
        }
    }
}

// MARK: - Leaving (PREF-18)

extension AppModel {
    /// Leave the open workspace: the server deactivates me and ends my sessions; this device
    /// forgets the account and opens another one (or the sign-in screen). Coming back needs an
    /// admin to reactivate me.
    func leaveWorkspace() async -> String? {
        guard let c = sync.config else { return "Not connected." }
        do {
            try await WorkspaceAPI.leave(c)
        } catch {
            return (error as? Membership.Failure)?.message ?? "The server didn't answer. Try again."
        }
        signOut()
        return nil
    }
}

/// Settings › Profile: "Leave workspace", with a confirmation.
struct LeaveWorkspaceSection: View {
    @Environment(AppModel.self) private var app
    @State private var confirming = false
    @State private var problem: String?

    var body: some View {
        let name = app.workspace.info?.name ?? "this workspace"
        SettingsSection(title: "Leave workspace", detail: "You lose access to \(name) and are signed out of it. Your issues and comments stay. To come back, an admin has to reactivate you.") {
            SettingsRow(label: "Leave \(name)", detail: problem, last: true) {
                BarButton(title: confirming ? "Cancel" : "Leave workspace…") { confirming.toggle(); problem = nil }.fixedSize()
            }
            if confirming {
                HStack {
                    Text("Leave \(name) now?").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    Spacer()
                    BarButton(title: "Leave", prominent: true) { Task { problem = await app.leaveWorkspace(); confirming = false } }.fixedSize()
                }
                .padding(.horizontal, 14).padding(.vertical, 10)
            }
        }
    }
}
