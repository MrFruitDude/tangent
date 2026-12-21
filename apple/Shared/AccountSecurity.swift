import SwiftUI
import TangentKit

/// Settings › Account › Security & access: passkeys (SEC-03), sessions with revoke one or all
/// (SEC-08) and logging out everywhere (SEC-07). The workspace's IP restrictions (SEC-05) are on
/// Settings › Security, for admins under Administration.
/// State lives here so automation (`Automation+Security.swift`) drives the same calls the page makes.
@MainActor @Observable
final class SecurityUI {
    static let shared = SecurityUI()

    var sessions: [SessionInfo] = []
    var passkeys: [PasskeyInfo] = []
    var allowlist: IPAllowlist?
    /// The IP restrictions editor's text (one entry per line).
    var allowlistDraft = ""
    var expanded: Set<String> = []
    var error: String?
    var notice: String?
    var busy = false
    var confirmRevokeAll = false
    /// The server no longer accepts this device's session (revoked, logged out elsewhere, idle).
    var ended = false
    /// The last "New passkey" page the app asked for (automation reads it instead of a browser opening).
    var lastPasskeyPage: URL?

    func reset() {
        sessions = []; passkeys = []; allowlist = nil; allowlistDraft = ""; expanded = []; error = nil; notice = nil; lastPasskeyPage = nil; ended = false
    }

    private func run(_ app: AppModel, _ what: String, _ body: (ServerConfig) async throws -> Void) async -> Bool {
        guard let config = app.sync.config else { error = "\(what): not signed in"; return false }
        busy = true; defer { busy = false }
        do { try await body(config); error = nil; ended = false; return true }
        catch let f as Membership.Failure where f.status == 401 {
            // Revoked elsewhere, logged out everywhere, or unused for 30 days (SEC-07, 08, 09).
            sessions = []; passkeys = []; allowlist = nil; ended = true
            self.error = "This session has ended: it was revoked, logged out on another device, or not used for 30 days. Log out and sign in again."
            return false
        }
        catch { self.error = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"; return false }
    }

    func load(_ app: AppModel) async {
        let admin = app.workspace.me?.isAdmin == true
        _ = await run(app, "Couldn't load security settings") { c in
            sessions = SecurityRules.sorted(try await SecurityAPI.sessions(c))
            passkeys = try await SecurityAPI.passkeys(c)
            if admin {
                let list = try await SecurityAPI.allowlist(c)
                allowlist = list
                allowlistDraft = list.ranges.joined(separator: "\n")
            } else {
                allowlist = nil
            }
        }
    }

    @discardableResult
    func revoke(_ s: SessionInfo, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't revoke the session") { c in try await SecurityAPI.revoke(c, id: s.id) }
        if ok { notice = "Revoked \(SecurityRules.title(s))."; await load(app) }
        return ok
    }

    @discardableResult
    func revokeOthers(_ app: AppModel) async -> Int? {
        var n: Int?
        if await run(app, "Couldn't revoke the sessions", { c in n = try await SecurityAPI.revokeOthers(c) }) {
            notice = n == 1 ? "Revoked 1 other session." : "Revoked \(n ?? 0) other sessions."
            await load(app)
        }
        return n
    }

    /// "New passkey": a one-time page on the server where the browser creates the passkey.
    @discardableResult
    func passkeyPage(_ app: AppModel) async -> URL? {
        var url: URL?
        _ = await run(app, "Couldn't start adding a passkey") { c in url = try await SecurityAPI.passkeyPage(c) }
        lastPasskeyPage = url
        if url != nil { notice = "Finish in your browser, then come back: the passkey shows up here." }
        return url
    }

    @discardableResult
    func removePasskey(_ p: PasskeyInfo, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't remove the passkey") { c in try await SecurityAPI.removePasskey(c, id: p.id) }
        if ok { notice = "Removed \(p.name)."; await load(app) }
        return ok
    }

    @discardableResult
    func renamePasskey(_ p: PasskeyInfo, to name: String, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't rename the passkey") { c in try await SecurityAPI.renamePasskey(c, id: p.id, name: name) }
        if ok { await load(app) }
        return ok
    }

    /// Entries in the draft the server would refuse.
    var invalidRanges: [String] { SecurityRules.ranges(in: allowlistDraft).filter { !SecurityRules.isRange($0) } }

    @discardableResult
    func saveAllowlist(_ app: AppModel) async -> Bool {
        let ranges = SecurityRules.ranges(in: allowlistDraft)
        if let bad = invalidRanges.first { error = "\u{201C}\(bad)\u{201D} is not an IP address or a CIDR range such as 203.0.113.0/24."; return false }
        return await run(app, "Couldn't save IP restrictions") { c in
            let list = try await SecurityAPI.setAllowlist(c, ranges: ranges)
            allowlist = list
            allowlistDraft = list.ranges.joined(separator: "\n")
            notice = list.enabled ? "Only the listed addresses can reach this workspace now." : "IP restrictions are off."
        }
    }
}

struct AccountSecuritySettings: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL

    var body: some View {
        let ui = SecurityUI.shared
        VStack(alignment: .leading, spacing: 0) {
            Text("Security & access").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Manage how you sign in and where you are signed in.").font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 24)
            if let e = ui.error {
                Text(e).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D")).padding(.bottom, 16).fixedSize(horizontal: false, vertical: true)
            } else if let n = ui.notice {
                Text(n).font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.bottom, 16).fixedSize(horizontal: false, vertical: true)
            }
            ForEach(SecurityPages.account(ended: ui.ended), id: \.self) { section in
                switch section {
                case .passkeys: passkeysSection(ui).id("passkeys")
                case .sessions: sessionsSection(ui).id("sessions")
                case .logOut:
                    SettingsSection(title: section.title, detail: "Logging out ends every session of this account, on this device and everywhere else.") {
                        SettingsRow(label: "Log out of all devices", detail: "You'll need to sign in again on each device.", last: true) {
                            Button("Log out everywhere", role: .destructive) { app.signOut() }
                                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color(hexString: "#E5484D"))
                        }
                    }
                case .ipRestrictions, .authentication: EmptyView()
                }
            }
        }
        .task { await ui.load(app) }
    }

    // MARK: Passkeys

    @ViewBuilder private func passkeysSection(_ ui: SecurityUI) -> some View {
        SettingsSection(title: "Passkeys", detail: "Sign in with Face ID, Touch ID, a security key or your password manager instead of an emailed code. Add one for each device you use.") {
            ForEach(ui.passkeys) { p in
                SettingsRow(label: p.name, detail: passkeyDetail(p)) {
                    Button("Remove", role: .destructive) { Task { await ui.removePasskey(p, app) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color(hexString: "#E5484D"))
                }
            }
            SettingsRow(label: ui.passkeys.isEmpty ? "No passkeys yet" : "Add another passkey",
                        detail: "Opens a page on this server in your browser to create the passkey.", last: true) {
                BarButton(title: "New passkey", prominent: ui.passkeys.isEmpty) {
                    Task { if let u = await ui.passkeyPage(app) { openURL(u) } }
                }.fixedSize().disabled(ui.busy)
            }
        }
    }

    private func passkeyDetail(_ p: PasskeyInfo) -> String {
        var parts = ["Added \(date(p.createdAt))"]
        parts.append(p.lastUsedAt.map { "last used \(date($0))" } ?? "never used")
        return parts.joined(separator: " · ")
    }

    // MARK: Sessions

    @ViewBuilder private func sessionsSection(_ ui: SecurityUI) -> some View {
        @Bindable var ui = ui
        let others = ui.sessions.filter { !$0.current }
        SettingsSection(title: "Sessions", detail: "Devices and browsers signed in to your account. A session you don't use for 30 days ends on its own.") {
            if ui.ended {
                SettingsRow(label: "Signed out", detail: "This device's session has ended. Log out, then sign in again.", last: true) {
                    BarButton(title: "Log out", prominent: true) { app.signOut() }.fixedSize()
                }
            } else if ui.sessions.isEmpty {
                SettingsRow(label: "No sign-in sessions", detail: "This device uses an API token, which is not a sign-in session.", last: others.isEmpty) { EmptyView() }
            }
            ForEach(Array(ui.sessions.enumerated()), id: \.element.id) { i, s in
                sessionRow(s, ui: ui, last: i == ui.sessions.count - 1 && others.isEmpty)
            }
            if !others.isEmpty {
                SettingsRow(label: "Revoke all other sessions", detail: "Every device but this one is signed out.", last: true) {
                    Button("Revoke all", role: .destructive) { ui.confirmRevokeAll = true }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color(hexString: "#E5484D"))
                }
            }
        }
        .confirmationDialog("Revoke \(others.count) other \(others.count == 1 ? "session" : "sessions")?", isPresented: $ui.confirmRevokeAll) {
            Button("Revoke all", role: .destructive) { Task { await ui.revokeOthers(app) } }
        }
    }

    private func sessionRow(_ s: SessionInfo, ui: SecurityUI, last: Bool) -> some View {
        let open = ui.expanded.contains(s.id)
        return VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .center, spacing: 12) {
                Image(systemName: icon(s)).font(.system(size: 15)).foregroundStyle(Color.cText2).frame(width: 28, height: 28)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(SecurityRules.title(s)).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        if s.current {
                            Text("Current").font(.inter(11, .medium)).foregroundStyle(Color.cAccent)
                                .padding(.horizontal, 6).frame(height: 18)
                                .background(Color.cAccent.opacity(0.12), in: RoundedRectangle(cornerRadius: 4))
                        }
                    }
                    Text(SecurityRules.detail(s)).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer(minLength: 12)
                if !s.current {
                    Button("Revoke access", role: .destructive) { Task { await ui.revoke(s, app) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color(hexString: "#E5484D"))
                }
                Image(systemName: open ? "chevron.up" : "chevron.down").font(.system(size: 10, weight: .semibold)).foregroundStyle(Color.cText3)
            }
            .contentShape(Rectangle())
            .onTapGesture { if open { ui.expanded.remove(s.id) } else { ui.expanded.insert(s.id) } }
            if open {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(SecurityRules.facts(s), id: \.0) { k, v in
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(k).font(.inter(12)).foregroundStyle(Color.cText3).frame(width: 120, alignment: .leading)
                            Text(v).font(.inter(12)).foregroundStyle(Color.cText2).textSelection(.enabled).lineLimit(2)
                        }
                    }
                }
                .padding(.leading, 40).padding(.top, 8)
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    private func icon(_ s: SessionInfo) -> String {
        if s.client.contains("iOS") { return "iphone" }
        if s.client.hasPrefix("Tangent") { return "laptopcomputer" }
        if s.client.contains(" on ") { return "globe" }
        return "terminal"
    }

    private func date(_ s: String) -> String { ISO8601DateFormatter.flexible(s).map { DateText.relative($0) } ?? s }
}

/// Settings › Security (admins): the workspace's IP restrictions (SEC-05), under
/// Administration › Security, apart from each person's own sessions and passkeys.
struct WorkspaceSecuritySettings: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = SecurityUI.shared
        VStack(alignment: .leading, spacing: 0) {
            Text("Security").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Workspace-wide access rules. They apply to every member, in the apps, the API and sync.").font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 24)
            if let e = ui.error {
                Text(e).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D")).padding(.bottom, 16).fixedSize(horizontal: false, vertical: true)
            } else if let n = ui.notice {
                Text(n).font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.bottom, 16).fixedSize(horizontal: false, vertical: true)
            }
            let sections = ui.ended ? [] : SecurityPages.workspace(isAdmin: app.workspace.me?.isAdmin == true)
            if sections.contains(.authentication) {
                IdentitySummarySection().id("authentication")  // IdentitySettings.swift (SEC-04, SEC-11)
            }
            if sections.contains(.ipRestrictions) {
                // Admins read the list; only owners change it (MEM-07).
                let owner = MemberRules.changesSecurity(app.workspace.me)
                ipSection(ui).id("ip-restrictions").disabled(!owner)
                if !owner {
                    Text(MemberRules.ownersOnlyNote).font(.inter(12)).foregroundStyle(Color.cText3).padding(.top, 6)
                        .accessibilityIdentifier("ip-owners-only")
                }
            } else if !ui.ended {
                Text("Only workspace admins can change the workspace's security settings.").font(.inter(13)).foregroundStyle(Color.cText3)
            }
        }
        .task { ui.notice = nil; await ui.load(app) }
    }

    // MARK: IP restrictions (admins)

    @ViewBuilder private func ipSection(_ ui: SecurityUI) -> some View {
        @Bindable var ui = ui
        let list = ui.allowlist
        SettingsSection(title: SecuritySection.ipRestrictions.title, detail: "Only these addresses and CIDR ranges can reach the workspace. Owners keep access from anywhere, so a wrong list can always be fixed.") {
            SettingsRow(label: list?.enabled == true ? "On: \(list?.ranges.count ?? 0) allowed \(list?.ranges.count == 1 ? "entry" : "entries")" : "Off: every address is allowed",
                        detail: list?.yourIp.map { "Your current address is \($0)." }) { EmptyView() }
            VStack(alignment: .leading, spacing: 8) {
                TextEditor(text: $ui.allowlistDraft)
                    .font(.system(size: 12.5, design: .monospaced)).scrollContentBackground(.hidden)
                    .padding(6).frame(height: 96)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(ui.invalidRanges.isEmpty ? Color.cBorder : Color(hexString: "#E5484D"), lineWidth: 1))
                HStack {
                    Text(ui.invalidRanges.isEmpty ? "One address or range per line, e.g. 203.0.113.0/24 or 2001:db8::/32. Leave empty to turn restrictions off."
                         : "Not an address or range: \(ui.invalidRanges.joined(separator: ", "))")
                        .font(.inter(12)).foregroundStyle(ui.invalidRanges.isEmpty ? Color.cText3 : Color(hexString: "#E5484D"))
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 12)
                    BarButton(title: "Save", prominent: true) { Task { await ui.saveAllowlist(app) } }.fixedSize().disabled(ui.busy || !ui.invalidRanges.isEmpty)
                }
            }
            .padding(14)
        }
    }

}

/// The connect screen's other ways in: Google and a passkey, both finished in the browser on the
/// server's own pages, which hand back a `tangent://connect` link (SEC-02, SEC-03).
@MainActor @Observable
final class OtherSignInUI {
    static let shared = OtherSignInUI()
    var methods: SignInMethods?
    var error: String?
    /// The page the last button opened (automation reads it; no browser opens during automation).
    var lastPage: URL?
    /// Look up what the typed server offers (SEC-11: single sign-on shows only when it is on).
    /// Asked each time the connect screen appears or the address changes: an admin may have
    /// turned SAML on or off since.
    func lookUp(server: URL?) async {
        guard let server else { methods = nil; return }
        methods = try? await SecurityAPI.methods(server: server)
    }

    /// The page for `kind` (`google` or `passkey`) on the typed server, or an explanation.
    func page(_ kind: String, server: URL?) async -> URL? {
        guard let server else { error = "Enter the server address first."; return nil }
        do {
            let m = try await SecurityAPI.methods(server: server)
            methods = m
            let path = switch kind {
            case "google": m.googleStart
            case "saml": m.saml == true ? m.samlStart : nil  // SEC-11 (IdentitySettings.swift)
            default: m.passkey ? m.passkeyPage : nil
            }
            guard let path, let url = SecurityAPI.page(server: server, path: path) else {
                error = switch kind {
                case "google": "This server doesn't offer Google sign-in. Sign in with email instead."
                case "saml": "This server doesn't offer single sign-on. Sign in with email instead."
                default: "This server doesn't offer passkey sign-in."
                }
                return nil
            }
            error = nil
            lastPage = url
            return url
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "Couldn't reach the server. Check the address."
            return nil
        }
    }
}

struct OtherSignInMethods: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL

    var body: some View {
        let ui = OtherSignInUI.shared
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                Text("or").font(.inter(12)).foregroundStyle(Color.cText3)
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            }
            HStack(spacing: 8) {
                method("Continue with Google", symbol: "g.circle", kind: "google")
                method("Sign in with a passkey", symbol: "person.badge.key", kind: "passkey")
            }
            // Only when the server lists SAML as on (`/api/auth/methods`).
            if ui.methods?.offersSingleSignOn == true {
                method("Continue with single sign-on", symbol: "building.2", kind: "saml")
            }
            if let e = ui.error {
                Text(e).font(.inter(12)).foregroundStyle(Color(hexString: "#E5484D")).fixedSize(horizontal: false, vertical: true)
            } else {
                Text("Each finishes in your browser, which then offers Open in Tangent.").font(.inter(12)).foregroundStyle(Color.cText3)
            }
        }
        .task(id: app.connectForm.serverURL) {
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            await ui.lookUp(server: app.connectForm.serverURL)
        }
    }

    private func method(_ title: String, symbol: String, kind: String) -> some View {
        Button {
            Task { if let u = await OtherSignInUI.shared.page(kind, server: app.connectForm.serverURL) { openURL(u) } }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: symbol).font(.system(size: 13))
                Text(title).font(.inter(12.5, .medium))
            }
            .foregroundStyle(Color.cText).frame(maxWidth: .infinity).frame(height: 32)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .buttonStyle(.plain)
    }
}
