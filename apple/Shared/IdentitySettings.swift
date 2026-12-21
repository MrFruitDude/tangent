import SwiftUI
import TangentKit

// Settings › Identity (admins): allowed sign-in methods (SEC-04), SAML single sign-on with
// several identity providers (SEC-11), claimed domains (SEC-12), SCIM provisioning with group
// push, role groups and the admin overrides (SEC-13 to SEC-16), and enterprise-managed MCP
// sign-in (API-34). The
// Security page shows a summary with Configure, which opens this page.

@MainActor @Observable
final class IdentityUI {
    static let shared = IdentityUI()

    var config: IdentityConfig?
    var error: String?
    var notice: String?
    var busy = false
    /// A SCIM token just generated, shown once.
    var newToken: String?
    // Drafts.
    var providerName = ""
    var providerMetadata = ""
    var addingProvider = false
    var domainDraft = ""
    var domainProvider: String?
    var vendorIssuer = ""
    var mcpIssuers: [String: String] = [:]

    func reset() {
        config = nil; error = nil; notice = nil; newToken = nil; providerName = ""; providerMetadata = ""; addingProvider = false
        domainDraft = ""; domainProvider = nil; vendorIssuer = ""; mcpIssuers = [:]
    }

    @discardableResult
    func run(_ app: AppModel, _ what: String, notice: String? = nil, _ body: (ServerConfig) async throws -> IdentityConfig) async -> Bool {
        guard let c = app.sync.config else { error = "\(what): not signed in"; return false }
        busy = true; defer { busy = false }
        do {
            let next = try await body(c)
            if let t = next.token { newToken = t }
            apply(next)
            error = nil
            self.notice = notice
            return true
        } catch {
            self.error = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"
            return false
        }
    }

    private func apply(_ c: IdentityConfig) {
        config = c
        if vendorIssuer.isEmpty { vendorIssuer = c.mcpVendor.issuer ?? "" }
        for p in c.identityProviders where mcpIssuers[p.id] == nil { mcpIssuers[p.id] = p.mcp.issuer ?? "" }
    }

    func load(_ app: AppModel) async {
        guard app.workspace.me?.isAdmin == true else { return }
        await run(app, "Couldn't load identity settings") { try await IdentityAPI.load($0) }
    }

    func setMethod(_ key: String, _ on: Bool, _ app: AppModel) async -> Bool {
        guard let m = config?.methods else { return false }
        guard let next = IdentityRules.toggled(m, key, on) else { error = "Allow at least one sign-in method."; return false }
        let body = IdentityAPI.json(IdentityAPI.methodsBody(next))
        return await run(app, "Couldn't change sign-in methods") { try await IdentityAPI.settings($0, body) }
    }

    func setSaml(_ on: Bool, _ app: AppModel) async -> Bool {
        let body = IdentityAPI.json(["saml_enabled": on])
        return await run(app, "Couldn't change single sign-on") { try await IdentityAPI.settings($0, body) }
    }

    func setOtherDomains(_ on: Bool, _ app: AppModel) async -> Bool {
        let body = IdentityAPI.json(["allow_other_domains": on])
        return await run(app, "Couldn't change other domains") { try await IdentityAPI.settings($0, body) }
    }

    func addProvider(_ app: AppModel) async -> Bool {
        let name = providerName.trimmingCharacters(in: .whitespaces)
        guard !providerMetadata.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { error = "Paste the identity provider's metadata XML or its metadata URL."; return false }
        let ok = await run(app, "Couldn't add the identity provider", notice: "Identity provider added. Claim its domains below.") {
            try await IdentityAPI.addProvider($0, name: name.isEmpty ? "Identity provider" : name, metadata: providerMetadata)
        }
        if ok { providerName = ""; providerMetadata = ""; addingProvider = false }
        return ok
    }

    func removeProvider(_ id: String, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't remove the identity provider") { try await IdentityAPI.removeProvider($0, id: id) }
    }

    func setMcp(_ id: String, enabled: Bool, _ app: AppModel) async -> Bool {
        let issuer = (mcpIssuers[id] ?? "").trimmingCharacters(in: .whitespaces)
        let body = IdentityAPI.json(["mcp_enabled": enabled, "mcp_issuer": issuer.isEmpty ? NSNull() : issuer])
        return await run(app, "Couldn't change MCP sign-in") { try await IdentityAPI.updateProvider($0, id: id, body) }
    }

    func addDomain(_ app: AppModel) async -> Bool {
        guard let d = IdentityRules.normalizedDomain(domainDraft) else { error = "Enter a domain like example.com."; return false }
        let ok = await run(app, "Couldn't add the domain", notice: "Add the TXT record to \(d)'s DNS, then verify.") { try await IdentityAPI.addDomain($0, domain: d, idp: domainProvider) }
        if ok { domainDraft = "" }
        return ok
    }

    func verifyDomain(_ d: String, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't verify \(d)", notice: "\(d) is claimed.") { try await IdentityAPI.verifyDomain($0, domain: d) }
    }

    func setDomainProvider(_ d: String, _ idp: String?, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't change \(d)") { try await IdentityAPI.setDomainProvider($0, domain: d, idp: idp) }
    }

    func removeDomain(_ d: String, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't remove \(d)") { try await IdentityAPI.removeDomain($0, domain: d) }
    }

    func setScim(_ body: [String: Any], _ what: String, _ app: AppModel) async -> Bool {
        let data = IdentityAPI.json(body)
        return await run(app, what) { try await IdentityAPI.scim($0, data) }
    }

    func generateToken(_ app: AppModel) async -> Bool {
        await run(app, "Couldn't generate a SCIM token", notice: "Copy the token into your identity provider now. It is shown once.") { try await IdentityAPI.newScimToken($0) }
    }

    func setMapping(_ team: String, _ name: String, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't change the group mapping") { try await IdentityAPI.teamMapping($0, team: team, groupName: name.isEmpty ? nil : name) }
    }

    func unlinkTeam(_ team: String, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't unlink the team") { try await IdentityAPI.unlinkTeam($0, team: team) }
    }

    func unlinkGuest(_ user: String, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't unlink the guest") { try await IdentityAPI.unlinkGuest($0, user: user) }
    }

    func setVendor(_ on: Bool, _ app: AppModel) async -> Bool {
        let issuer = vendorIssuer.trimmingCharacters(in: .whitespaces)
        return await run(app, "Couldn't change AI vendor sign-in") { try await IdentityAPI.vendor($0, enabled: on, issuer: issuer.isEmpty ? nil : issuer) }
    }
}

private let errorRed = Color(hexString: "#E5484D")

/// The Security page's Authentication section: a summary of this page, with Configure.
struct IdentitySummarySection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = IdentityUI.shared
        SettingsSection(title: SecuritySection.authentication.title, detail: "Which sign-in methods members may use, and single sign-on with SAML and SCIM provisioning.") {
            SettingsRow(label: "Login methods", detail: ui.config.map { IdentityRules.summary($0.methods) } ?? "…") {
                BarButton(title: "Configure") { app.go(.settings(.identity)); app.settingsScrollTarget = "identity-methods" }.fixedSize()
            }
            SettingsRow(label: "SAML & SCIM", detail: ui.config.map { IdentityRules.ssoSummary($0) } ?? "…", last: true) {
                BarButton(title: "Configure") { app.go(.settings(.identity)); app.settingsScrollTarget = "identity-saml" }.fixedSize()
            }
        }
        .task { if ui.config == nil { await ui.load(app) } }
    }
}

struct IdentitySettingsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = IdentityUI.shared
        VStack(alignment: .leading, spacing: 0) {
            Text("Identity").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Sign-in methods, single sign-on through your identity provider, and provisioning with SCIM. Owners can always sign in with any method, so a wrong setting can be fixed.")
                .font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 24).fixedSize(horizontal: false, vertical: true)
            if let e = ui.error {
                Text(e).font(.inter(12.5)).foregroundStyle(errorRed).padding(.bottom, 16).fixedSize(horizontal: false, vertical: true).id("identity-error")
            } else if let n = ui.notice {
                Text(n).font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.bottom, 16).fixedSize(horizontal: false, vertical: true)
            }
            if app.workspace.me?.isAdmin != true {
                Text("Only workspace admins can change identity settings.").font(.inter(13)).foregroundStyle(Color.cText3)
            } else if let c = ui.config {
                // Sign-in security is an owner power (MEM-07): admins read it, every control off.
                let owner = MemberRules.changesSecurity(app.workspace.me)
                if !owner {
                    Text(MemberRules.ownersOnlyNote).font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 16)
                        .accessibilityIdentifier("identity-owners-only")
                }
                VStack(alignment: .leading, spacing: 0) {
                    methods(c, ui).id("identity-methods")
                    saml(c, ui).id("identity-saml")
                    domains(c, ui).id("identity-domains")
                    scim(c, ui).id("identity-scim")
                    mcp(c, ui).id("identity-mcp")
                }
                .disabled(!owner)
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .task { ui.notice = nil; await ui.load(app) }
    }

    private func toggle(_ label: String, _ on: Bool, disabled: Bool = false, _ set: @escaping (Bool) -> Void) -> some View {
        Toggle(label, isOn: Binding(get: { on }, set: set)).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(disabled)
    }

    private func mono(_ s: String) -> some View {
        Text(s).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText2).textSelection(.enabled).lineLimit(1).truncationMode(.middle)
    }

    private func badge(_ text: String, ok: Bool) -> some View {
        Text(text).font(.inter(11.5, .medium)).foregroundStyle(ok ? Color(hexString: "#27A644") : Color.cText3)
            .padding(.horizontal, 7).frame(height: 20)
            .background((ok ? Color(hexString: "#27A644") : Color.cText3).opacity(0.12), in: Capsule())
    }

    // MARK: Authentication methods (SEC-04)

    @ViewBuilder private func methods(_ c: IdentityConfig, _ ui: IdentityUI) -> some View {
        SettingsSection(title: IdentitySection.methods.title, detail: "Members may sign in only with the methods turned on. Owners keep every method; guests invited directly aren't restricted.") {
            ForEach(Array(IdentityRules.methods.enumerated()), id: \.offset) { i, m in
                SettingsRow(label: m.1, detail: m.2, last: i == IdentityRules.methods.count - 1) {
                    toggle(m.1, IdentityRules.allows(c.methods, m.0), disabled: ui.busy) { on in Task { await ui.setMethod(m.0, on, app) } }
                }
            }
        }
    }

    // MARK: SAML (SEC-11)

    @ViewBuilder private func saml(_ c: IdentityConfig, _ ui: IdentityUI) -> some View {
        @Bindable var ui = ui
        SettingsSection(title: IdentitySection.saml.title, detail: "People on claimed domains sign in through their identity provider. Their account is created the first time they sign in.") {
            SettingsRow(label: "Require single sign-on", detail: c.identityProviders.isEmpty ? "Add an identity provider first." : "For people on claimed domains tied to an identity provider") {
                toggle("Require single sign-on", c.samlEnabled, disabled: ui.busy || c.identityProviders.isEmpty) { on in Task { await ui.setSaml(on, app) } }
            }
            SettingsRow(label: "Allow other domains", detail: "People whose email domain isn't claimed may use the other sign-in methods, for contractors without an account in your identity provider") {
                toggle("Allow other domains", c.allowOtherDomains, disabled: ui.busy) { on in Task { await ui.setOtherDomains(on, app) } }
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("Enter these in your identity provider").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                spRow("ACS URL", c.sp.acsUrl)
                spRow("Entity ID (audience)", c.sp.entityId)
                spRow("Metadata", c.sp.metadataUrl)
                spRow("Name ID", "Email address")
            }
            .padding(14)
            .overlay(alignment: .bottom) { SettingsDivider() }
            HStack {
                Text("Connected identity providers").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                Spacer()
                if !c.identityProviders.isEmpty {
                    BarButton(title: ui.addingProvider ? "Cancel" : "Add identity provider", glyph: ui.addingProvider ? nil : "plus") { ui.addingProvider.toggle() }.fixedSize()
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 10)
            if ui.addingProvider || c.identityProviders.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    TextField("Name, e.g. Okta", text: $ui.providerName).textFieldStyle(.plain).font(.inter(13))
                        .padding(.horizontal, 9).frame(height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    TextEditor(text: $ui.providerMetadata)
                        .font(.system(size: 12, design: .monospaced)).scrollContentBackground(.hidden)
                        .padding(6).frame(height: 80)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    HStack {
                        Text("Paste the metadata XML, or its URL (https://…).").font(.inter(12)).foregroundStyle(Color.cText3)
                        Spacer()
                        BarButton(title: "Continue", prominent: true) { Task { await ui.addProvider(app) } }.fixedSize().disabled(ui.busy)
                    }
                }
                .padding(.horizontal, 14).padding(.bottom, 12)
            }
            ForEach(c.identityProviders) { p in provider(p, ui) }
        }
    }

    private func spRow(_ label: String, _ value: String) -> some View {
        HStack(spacing: 10) {
            Text(label).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 150, alignment: .leading)
            mono(value)
            Spacer(minLength: 0)
        }
    }

    @ViewBuilder private func provider(_ p: IdentityProvider, _ ui: IdentityUI) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Image(systemName: "building.2").font(.system(size: 13)).foregroundStyle(Color.cText2)
                Text(p.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                if !p.domains.isEmpty { Text(p.domains.joined(separator: ", ")).font(.inter(12)).foregroundStyle(Color.cText3) }
                Spacer()
                BarButton(title: "Remove") { Task { await ui.removeProvider(p.id, app) } }.fixedSize()
            }
            mono(p.entityId)
            Text("Signs in at \(p.ssoUrl)").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1).truncationMode(.middle)
            ForEach(p.certificates, id: \.self) { cert in Text(IdentityRules.certificateDetail(cert)).font(.inter(12)).foregroundStyle(Color.cText3) }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .overlay(alignment: .top) { SettingsDivider() }
    }

    // MARK: Domains (SEC-12)

    @ViewBuilder private func domains(_ c: IdentityConfig, _ ui: IdentityUI) -> some View {
        @Bindable var ui = ui
        SettingsSection(title: IdentitySection.domains.title, detail: "Claim the email domains your organization owns with a DNS TXT record, and choose the identity provider each one signs in through.") {
            ForEach(c.domains) { d in domainRow(d, c, ui) }
            HStack(spacing: 8) {
                TextField("example.com", text: $ui.domainDraft).textFieldStyle(.plain).font(.inter(13))
                    .padding(.horizontal, 9).frame(height: 28)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    .onSubmit { Task { await ui.addDomain(app) } }
                providerMenu(selected: ui.domainProvider, c) { ui.domainProvider = $0 }
                BarButton(title: "Add domain", prominent: true) { Task { await ui.addDomain(app) } }.fixedSize().disabled(ui.busy)
            }
            .padding(14)
        }
    }

    private func providerMenu(selected: String?, _ c: IdentityConfig, _ pick: @escaping (String?) -> Void) -> some View {
        Menu {
            Button("No identity provider") { pick(nil) }
            ForEach(c.identityProviders) { p in Button(p.name) { pick(p.id) } }
        } label: {
            Text(c.identityProviders.first { $0.id == selected }?.name ?? "No identity provider").font(.inter(12.5)).foregroundStyle(Color.cText2)
        }
        .identityMenuStyle().fixedSize()
    }

    @ViewBuilder private func domainRow(_ d: ClaimedDomain, _ c: IdentityConfig, _ ui: IdentityUI) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text(d.domain).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                badge(IdentityRules.domainStatus(d), ok: d.verified)
                Spacer()
                providerMenu(selected: d.idpId, c) { id in Task { await ui.setDomainProvider(d.domain, id, app) } }
                if !d.verified { BarButton(title: "Verify", prominent: true) { Task { await ui.verifyDomain(d.domain, app) } }.fixedSize() }
                BarButton(title: "Remove") { Task { await ui.removeDomain(d.domain, app) } }.fixedSize()
            }
            Text(IdentityRules.domainDetail(d, idps: c.identityProviders, samlOn: c.samlEnabled)).font(.inter(12)).foregroundStyle(Color.cText3)
            if !d.verified {
                HStack(spacing: 10) {
                    Text(d.record.type).font(.inter(11.5, .medium)).foregroundStyle(Color.cText2)
                    mono(d.record.name)
                    mono(d.record.value)
                }
                .padding(8).frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                if let e = d.checkError { Text(e).font(.inter(12)).foregroundStyle(errorRed).fixedSize(horizontal: false, vertical: true) }
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .overlay(alignment: .bottom) { SettingsDivider() }
    }

    // MARK: SCIM (SEC-13 to SEC-16)

    @ViewBuilder private func scim(_ c: IdentityConfig, _ ui: IdentityUI) -> some View {
        let s = c.scim
        SettingsSection(title: IdentitySection.scim.title, detail: "Your identity provider creates, updates and suspends members and pushes groups as teams. While it's on, members join through the identity provider; you can still invite guests.") {
            SettingsRow(label: "SCIM", detail: s.enabled ? "On · \(s.provisioned) provisioned \(s.provisioned == 1 ? "person" : "people")" : "Off. Incoming SCIM requests are refused.") {
                toggle("SCIM", s.enabled, disabled: ui.busy) { on in Task { await ui.setScim(["enabled": on], "Couldn't change SCIM", app) } }
            }
            SettingsRow(label: "Base connector URL") { mono(s.baseUrl) }
            SettingsRow(label: "Bearer token", detail: ui.newToken == nil ? (s.tokenSet ? "A token is set. A new one replaces it." : "No token yet") : "Shown once. Copy it into your identity provider now.") {
                if let t = ui.newToken { mono(t).frame(maxWidth: 260) }
                BarButton(title: s.tokenSet ? "Generate new token" : "Generate token") { Task { await ui.generateToken(app) } }.fixedSize()
            }
            groupHeader("Role management")
            ForEach(s.roleGroups) { g in
                SettingsRow(label: IdentityRules.roleTitle(g.role), detail: IdentityRules.roleDetail(g)) {
                    if g.linked {
                        mono(g.linkedName ?? g.groupName)
                    } else {
                        CommitField(placeholder: g.groupName, value: g.groupName, width: 200, allowEmpty: true) { name in
                            Task { await ui.setScim(["role_names": [g.role: name]], "Couldn't set the group name", app) }
                        }
                    }
                }
            }
            groupHeader("Teams")
            ForEach(s.teams) { t in
                SettingsRow(label: "\(t.name)  \(t.key)", detail: IdentityRules.teamDetail(t)) {
                    HStack(spacing: 8) {
                        if !t.private {
                            Toggle("Default", isOn: Binding(get: { s.defaultTeams.contains(t.teamId) }, set: { on in
                                let next = on ? s.defaultTeams + [t.teamId] : s.defaultTeams.filter { $0 != t.teamId }
                                Task { await ui.setScim(["default_teams": next], "Couldn't change default teams", app) }
                            })).identityCheckbox().font(.inter(12))
                        }
                        if t.linked {
                            BarButton(title: "Unlink") { Task { await ui.unlinkTeam(t.teamId, app) } }.fixedSize()
                        } else {
                            CommitField(placeholder: "SCIM group mapping", value: t.groupMapping ?? "", width: 170, allowEmpty: true) { name in
                                Task { await ui.setMapping(t.teamId, name, app) }
                            }
                        }
                    }
                }
            }
            if !s.guests.isEmpty {
                groupHeader("Guests").id("identity-guests")
                ForEach(s.guests) { g in
                    SettingsRow(label: g.name, detail: g.unlinked ? "Managed in Tangent, outside your identity provider" : (g.provisioned ? "Managed by your identity provider" : "Invited directly")) {
                        if g.provisioned && !g.unlinked { BarButton(title: "Unlink from identity provider") { Task { await ui.unlinkGuest(g.id, app) } }.fixedSize() }
                    }
                }
            }
            SettingsRow(label: "Manual suspension override", detail: IdentityRules.overrideDetail(s), last: true) {
                toggle("Manual suspension override", s.overrideBy != nil, disabled: ui.busy || !s.enabled) { on in Task { await ui.setScim(["override": on], "Couldn't change the override", app) } }
            }
        }
    }

    private func groupHeader(_ title: String) -> some View {
        Text(title).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
            .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 14).padding(.top, 12).padding(.bottom, 4)
    }

    // MARK: MCP (API-34)

    @ViewBuilder private func mcp(_ c: IdentityConfig, _ ui: IdentityUI) -> some View {
        @Bindable var ui = ui
        SettingsSection(title: IdentitySection.mcp.title, detail: "Members' AI clients connect to Tangent's MCP server with a sign-in your identity provider or AI vendor issues, without a separate consent step. They keep their own permissions.") {
            ForEach(c.identityProviders) { p in
                SettingsRow(label: "\(p.name): enterprise-managed sign-in", detail: "The issuer URI of its authorization server") {
                    HStack(spacing: 8) {
                        TextField("https://your-org.okta.com", text: Binding(get: { ui.mcpIssuers[p.id] ?? "" }, set: { ui.mcpIssuers[p.id] = $0 }))
                            .textFieldStyle(.plain).font(.inter(12.5)).padding(.horizontal, 8).frame(width: 210, height: 26)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        toggle("\(p.name): enterprise-managed sign-in", p.mcp.enabled, disabled: ui.busy) { on in Task { await ui.setMcp(p.id, enabled: on, app) } }
                    }
                }
            }
            SettingsRow(label: "AI vendor-issued sign-in", detail: "Paste the vendor's issuer URL, and give the vendor this workspace's tenant ID: \(c.mcpVendor.tenantId)") {
                HStack(spacing: 8) {
                    TextField("Issuer URL", text: $ui.vendorIssuer)
                        .textFieldStyle(.plain).font(.inter(12.5)).padding(.horizontal, 8).frame(width: 210, height: 26)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    toggle("AI vendor-issued sign-in", c.mcpVendor.enabled, disabled: ui.busy) { on in Task { await ui.setVendor(on, app) } }
                }
            }
            SettingsRow(label: "Token endpoint", detail: "AI clients exchange the signed assertion here (JWT bearer grant)", last: true) { mono(c.tokenEndpoint) }
        }
    }
}

private extension View {
    @ViewBuilder func identityCheckbox() -> some View {
        #if os(macOS)
        toggleStyle(.checkbox)
        #else
        self
        #endif
    }

    @ViewBuilder func identityMenuStyle() -> some View {
        #if os(macOS)
        menuStyle(.borderlessButton)
        #else
        self
        #endif
    }
}

/// A team's SCIM group mapping, in its General settings (SEC-14): the
/// directory group that links to this team when the identity provider pushes it. Shows whether
/// the team is linked and leads to Settings › Identity for the rest of SCIM.
struct TeamScimMappingRow: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ui = IdentityUI.shared
        let row = ui.config?.scim.teams.first { $0.teamId == team.id }
        let detail: String = {
            if let row, row.linked { return IdentityRules.teamDetail(row) }
            if ui.config?.scim.enabled == false { return "Used once SCIM provisioning is on." }
            return "The directory group whose members become this team's members when your identity provider pushes it."
        }()
        SettingsRow(label: "SCIM group mapping", detail: detail, last: true) {
            HStack(spacing: 8) {
                CommitField(placeholder: "Group name", value: row?.groupMapping ?? "", width: 180, allowEmpty: true) { name in
                    Task { _ = await ui.setMapping(team.id, name, app) }
                }
                .accessibilityIdentifier("team-scim-mapping-field")
                BarButton(title: "Identity settings") { app.go(.settings(.identity)); app.settingsScrollTarget = "identity-scim" }.fixedSize()
            }
        }
        .task(id: team.id) { if ui.config == nil { await ui.load(app) } }
    }
}
