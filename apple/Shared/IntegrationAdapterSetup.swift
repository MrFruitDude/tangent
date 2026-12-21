import SwiftUI
import TangentKit

// MARK: Inbound adapter setup (Vercel, Netlify, Canny, Featurebase, the form tools)

/// What the setup panel under a directory listing holds: the team and signing secret for a
/// new address, the address just made (its URL is shown once), and the listing's addresses.
struct AdapterSetupState {
    var team: String?
    let panelID = UUID()
    var secret = ""
    #if DEBUG && os(macOS)
    var sreFixturePort: UInt16?
    #endif
    var allQuietRegion = "us"
    var allQuietKey = ""
    /// The address just made or rotated, with the secret it was made with: shown once.
    var created: InboundToken?
    var createdSecret: String?
    /// The address whose secret was just rotated, with the new secret: shown once. Its URL stays.
    var rotated: InboundToken?
    var rotatedSecret: String?
    var addresses: [InboundToken] = []
    var error: String?
    var busy = false
}

extension AppModel {
    var mayManageIntegrations: Bool { MemberRules.may("manage_integrations", me: workspace.me, permissions: memberAdmin.permissions) }

    /// Opens (or closes, when open) a listing's setup panel and loads its addresses.
    func toggleAdapterSetup(_ entry: IntegrationDirectory.Entry) async {
        if integrationDirectory.expanded == entry.id { integrationDirectory.expanded = nil; integrationDirectory.adapter = AdapterSetupState(); return }
        integrationDirectory.expanded = entry.id
        integrationDirectory.adapter = AdapterSetupState(team: workspace.sortedTeams.first?.id)
        await loadAdapterAddresses(entry)
    }

    func loadAdapterAddresses(_ entry: IntegrationDirectory.Entry) async {
        guard let c = sync.config, mayManageIntegrations else { return }
        let panelID = integrationDirectory.adapter.panelID
        do {
            let addresses = try await InboundAPI.list(c)
            guard panelID == integrationDirectory.adapter.panelID else { return }
            integrationDirectory.adapter.addresses = InboundSetup.addresses(for: entry.name, in: addresses)
        } catch {
            guard panelID == integrationDirectory.adapter.panelID else { return }
            integrationDirectory.adapter.error = "Couldn't load addresses: \(Self.message(error))"
        }
    }

    /// Makes an address for the listing in the chosen team, signed with the secret.
    func createAdapterAddress(_ entry: IntegrationDirectory.Entry) async {
        var s = integrationDirectory.adapter
        guard let c = sync.config, let team = s.team else { return }
        let lookup = entry.id == "allquiet"
        guard !s.busy else { return }
        guard !lookup || InboundSetup.validAllQuietKey(s.allQuietKey) else {
            integrationDirectory.adapter.error = "Enter an All Quiet API key with incidents:get access."
            return
        }
        let secret = lookup ? InboundSetup.generateSecret() : s.secret.trimmingCharacters(in: .whitespacesAndNewlines)
        guard InboundSetup.validSecret(secret) else { integrationDirectory.adapter.error = "The signing secret must be 8 to 200 characters."; return }
        s.busy = true; integrationDirectory.adapter = s
        defer { if s.panelID == integrationDirectory.adapter.panelID { integrationDirectory.adapter.busy = false } }
        do {
            let made = try await InboundAPI.create(c, team: team, label: entry.name, signingSecret: secret,
                allQuiet: lookup ? (s.allQuietRegion, s.allQuietKey) : nil)
            guard s.panelID == integrationDirectory.adapter.panelID else { return }
            integrationDirectory.adapter.allQuietKey = ""
            if lookup && made.allQuietRegion != s.allQuietRegion {
                integrationDirectory.adapter.error = "Upgrade your Tangent server to enable All Quiet incident lookup."
                await loadAdapterAddresses(entry)
                return
            }
            integrationDirectory.adapter.created = made
            integrationDirectory.adapter.createdSecret = secret
            integrationDirectory.adapter.rotated = nil; integrationDirectory.adapter.rotatedSecret = nil
            integrationDirectory.adapter.secret = ""
            integrationDirectory.adapter.error = nil
            await loadAdapterAddresses(entry)
            await loadIntegrationDirectory()
        } catch {
            guard s.panelID == integrationDirectory.adapter.panelID else { return }
            integrationDirectory.adapter.error = "Couldn't make the address: \(Self.message(error))"
        }
    }

    /// A new signing secret for an address, in place: the typed one, or one the server makes
    /// when the field is empty. The address and its URL stay; the old secret stops working.
    func rotateAdapterSecret(_ entry: IntegrationDirectory.Entry, address id: String) async {
        guard let c = sync.config, let address = integrationDirectory.adapter.addresses.first(where: { $0.id == id }) else { return }
        let typed = integrationDirectory.adapter.secret.trimmingCharacters(in: .whitespacesAndNewlines)
        guard typed.isEmpty || InboundSetup.validSecret(typed) else { integrationDirectory.adapter.error = "The signing secret must be 8 to 200 characters."; return }
        integrationDirectory.adapter.busy = true
        defer { integrationDirectory.adapter.busy = false }
        do {
            let rotated = try await InboundAPI.rotateSecret(c, id: id, secret: typed.isEmpty ? nil : typed)
            integrationDirectory.adapter.created = nil
            integrationDirectory.adapter.createdSecret = nil
            integrationDirectory.adapter.rotated = address
            integrationDirectory.adapter.rotatedSecret = rotated.signingSecret
            integrationDirectory.adapter.secret = ""
            integrationDirectory.adapter.error = nil
            await loadAdapterAddresses(entry)
        } catch {
            integrationDirectory.adapter.error = "Couldn't rotate the secret: \(Self.message(error))"
        }
    }

    func revokeAdapterAddress(_ entry: IntegrationDirectory.Entry, address id: String) async {
        guard let c = sync.config else { return }
        do {
            try await InboundAPI.revoke(c, id: id)
            if integrationDirectory.adapter.created?.id == id { integrationDirectory.adapter.created = nil; integrationDirectory.adapter.createdSecret = nil }
            if integrationDirectory.adapter.rotated?.id == id { integrationDirectory.adapter.rotated = nil; integrationDirectory.adapter.rotatedSecret = nil }
            await loadAdapterAddresses(entry)
            await loadIntegrationDirectory()
        } catch {
            integrationDirectory.adapter.error = "Couldn't revoke: \(Self.message(error))"
        }
    }

    static func message(_ error: Error) -> String { (error as? Membership.Failure)?.message ?? error.localizedDescription }
}

/// The panel under a listing with an inbound adapter: the URL to paste into the vendor and the
/// signing secret it signs with.
struct AdapterSetupPanel: View {
    @Environment(AppModel.self) private var app
    let entry: IntegrationDirectory.Entry
    let adapter: String
    @State private var investigations = false

    var body: some View {
        @Bindable var app = app
        let s = app.integrationDirectory.adapter
        VStack(alignment: .leading, spacing: 12) {
            if adapter == "betterstack" {
                HStack(spacing: 14) {
                    sourceButton("Webhooks", selected: false)
                    sourceButton("AI SRE findings", selected: true)
                }
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            }
            if adapter == "betterstack" && investigations {
                BetterStackPanel().id(s.panelID)
            } else if !app.mayManageIntegrations {
                Text("Only people who can manage integrations can set up \(entry.name). Ask a workspace admin.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3)
            } else {
                if let made = s.created, let url = InboundSetup.adapterURL(made, adapter: adapter) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Address for \(entry.name)")
                            .font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
                        if adapter == "allquiet", let secret = s.createdSecret, let template = InboundSetup.allQuietTemplate(url: url, secret: secret) {
                            BarButton(title: "Copy webhook template", prominent: true) { app.copy(template) }
                                .fixedSize().pointTarget("automation|allquiet|copy")
                            Text("In All Quiet, add an outbound Webhook with forwarding set to Always. Paste this template, load an incident and trigger a dummy request. Copy it now. It contains a secret shown only once.")
                                .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                        } else {
                            field("Webhook URL", url)
                            if let secret = s.createdSecret { field("Signing secret", secret) }
                            Text(adapter == "betterstack" ? "Copy both values now. In Better Stack, use the default outgoing webhook body and send the secret in X-Tangent-Secret or as the Basic auth password." : "Shown once. Paste this URL into \(entry.name) as the webhook address; deliveries must be signed with the secret.")
                                .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    .padding(10)
                    .background(Color.cAccent.opacity(0.06), in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cAccent.opacity(0.25), lineWidth: 1))
                }
                if let t = s.rotated, let secret = s.rotatedSecret {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("New signing secret for \(t.label ?? entry.name)")
                            .font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
                        field("Signing secret", secret)
                        Text(adapter == "allquiet" ? "Replace X-Tangent-Secret in your All Quiet template. The URL stays the same." : "Shown once. Enter this secret in \(entry.name). The webhook URL stays the same and the old secret no longer works.")
                            .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(10)
                    .background(Color.cAccent.opacity(0.06), in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cAccent.opacity(0.25), lineWidth: 1))
                    .accessibilityIdentifier("adapter-rotated")
                }
                if !s.addresses.isEmpty {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(s.addresses) { t in addressRow(t) }
                    }
                }
                HStack(spacing: 8) {
                    Menu {
                        ForEach(app.workspace.sortedTeams) { t in Button(t.name) { app.integrationDirectory.adapter.team = t.id } }
                    } label: { Chip { Text(s.team.flatMap { app.workspace.teams[$0]?.name } ?? "Team") } }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        .help("Issues from \(entry.name) are filed in this team")
                    if adapter == "allquiet" {
                        Picker("Region", selection: $app.integrationDirectory.adapter.allQuietRegion) {
                            Text("US").tag("us")
                            Text("EU").tag("eu")
                        }.labelsHidden().pickerStyle(.segmented).frame(width: 96)
                        SecureField("All Quiet API key", text: $app.integrationDirectory.adapter.allQuietKey)
                            .textFieldStyle(.plain).font(.inter(12.5))
                            .padding(.horizontal, 9).frame(height: 28)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    } else {
                        TextField("Signing secret", text: $app.integrationDirectory.adapter.secret)
                            .textFieldStyle(.plain).font(.system(size: 12, design: .monospaced))
                            .padding(.horizontal, 9).frame(height: 28)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        Button("Generate") { app.integrationDirectory.adapter.secret = InboundSetup.generateSecret() }
                            .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).fixedSize()
                    }
                    let valid = adapter == "allquiet" ? InboundSetup.validAllQuietKey(s.allQuietKey) : InboundSetup.validSecret(s.secret)
                    BarButton(title: s.busy ? "Creating…" : "Create address", prominent: true) { Task { await app.createAdapterAddress(entry) } }
                        .fixedSize()
                        .disabled(s.busy || s.team == nil || !valid)
                }
                Text(adapter == "allquiet" ? "Use a team API key with incidents:get access. Tangent encrypts the key on your server." : InboundSetup.secretHint(adapter) + " Rotating changes the secret and keeps the address, so only the secret changes in the vendor.")
                    .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
            if !investigations, let e = s.error { Text(e).font(.inter(12)).foregroundStyle(Color.red.opacity(0.9)).fixedSize(horizontal: false, vertical: true) }
        }
        .padding(.horizontal, 14).padding(.bottom, 12).padding(.top, 2)
    }

    private func sourceButton(_ label: String, selected: Bool) -> some View {
        Button(label) { investigations = selected }
            .buttonStyle(.plain).font(.inter(12.5, .medium))
            .foregroundStyle(investigations == selected ? Color.accentColor : Color.cText2)
            .accessibilityAddTraits(investigations == selected ? .isSelected : [])
            .pointTarget(selected ? "automation|sre|tab" : "automation|sre|hooks")
    }

    private func field(_ label: String, _ value: String) -> some View {
        HStack(spacing: 8) {
            Text(label).font(.inter(12)).foregroundStyle(Color.cText3).frame(width: 96, alignment: .leading)
            Text(value).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText)
                .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
            Spacer(minLength: 4)
            Button { app.copy(value) } label: { Glyph(name: "copy", size: 13).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help("Copy \(label.lowercased())")
        }
    }

    private func addressRow(_ t: InboundToken) -> some View {
        let team = t.teamKey ?? app.workspace.teams[t.teamId]?.key ?? ""
        let used = t.lastUsedAt.map { "last used \(DateText.relative(ISO8601DateFormatter.flexible($0) ?? Date()))" } ?? "never used"
        return HStack(spacing: 10) {
            Circle().fill(t.signed == true ? Color(hexString: "#4CB782") : Color(hexString: "#F2994A")).frame(width: 7, height: 7)
            Text(t.label ?? entry.name).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
            if let region = t.allQuietRegion { Text(region.uppercased()).font(.inter(11, .medium)).foregroundStyle(Color.cText3) }
            Text("\(team) · \(t.signed == true ? "signed" : "not signed") · \(used)").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            Spacer(minLength: 8)
            Button("Rotate secret") { Task { await app.rotateAdapterSecret(entry, address: t.id) } }
                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                .help("A new signing secret for this address (the one typed below, or one the server makes). The URL stays the same.")
            Button("Revoke", role: .destructive) { Task { await app.revokeAdapterAddress(entry, address: t.id) } }
                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
        }
        .padding(.vertical, 6)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}
