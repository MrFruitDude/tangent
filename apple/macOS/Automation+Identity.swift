#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Settings › Identity automation (SEC-04, SEC-11 to SEC-16, API-34). Each verb calls what the
/// page's control calls (`IdentityUI`), so a capture afterwards shows the result.
///
///     identity [section]                open Settings › Identity, load it, scroll to a section
///                                       (methods, saml, domains, scim, mcp); prints a summary
///     identity-security                 open Settings › Security (its Authentication summary)
///     identity-method <key> on|off      a login method's switch (email, google, passkey, saml)
///     identity-saml on|off              "Require single sign-on"
///     identity-other-domains on|off     "Allow other domains"
///     identity-idp-add <name>|<metadata path or URL>   "Add identity provider" with the metadata
///     identity-domain-add <domain>[|<idp name>]        "Add domain"
///     identity-domain-verify <domain>   "Verify"
///     identity-scim on|off              the SCIM switch
///     identity-scim-token               "Generate token" (prints the token shown once)
///     identity-role-name <role>|<name>  a role group's name field (owner, admin, guest)
///     identity-default-team <key> on|off  a team's Default checkbox
///     identity-mapping <key>|<group name> a team's SCIM group mapping field
///     identity-unlink-guest <name>      "Unlink from identity provider"
///     identity-override on|off          "Manual suspension override"
///     identity-mcp <idp name>|<issuer>|on|off   an identity provider's enterprise-managed sign-in
///     identity-vendor <issuer>|on|off   AI vendor-issued sign-in
///     signin-sso                        the connect screen's "Continue with single sign-on": the page it opens
extension Automation {
    func identityVerb(_ command: String, _ arg: String) async -> String? {
        let ui = IdentityUI.shared
        func on(_ s: String) -> Bool { s == "on" || s == "true" || s == "1" }
        func done(_ ok: Bool) -> String { ok ? "ok " + summary(ui) : "error \(ui.error ?? "")" }
        switch command {
        case "identity":
            app.go(.settings(.identity))
            await ui.load(app)
            if !arg.isEmpty { try? await Task.sleep(for: .milliseconds(300)); app.settingsScrollTarget = "identity-\(arg)" }
            return ui.config == nil ? "error \(ui.error ?? "admins only")" : "ok " + summary(ui)
        case "identity-security":
            app.go(.settings(.workspaceSecurity))
            await ui.load(app)
            return ui.config.map { "ok methods=\(IdentityRules.summary($0.methods)) sso=\(IdentityRules.ssoSummary($0))" } ?? "error \(ui.error ?? "")"
        case "identity-method":
            let f = arg.split(separator: " ").map(String.init)
            guard f.count == 2 else { return "error usage: identity-method <key> on|off" }
            return done(await ui.setMethod(f[0], on(f[1]), app))
        case "identity-saml": return done(await ui.setSaml(on(arg), app))
        case "identity-other-domains": return done(await ui.setOtherDomains(on(arg), app))
        case "identity-idp-add":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2 else { return "error usage: identity-idp-add <name>|<metadata path or URL>" }
            ui.addingProvider = true
            ui.providerName = f[0]
            ui.providerMetadata = f[1].hasPrefix("/") ? ((try? String(contentsOfFile: f[1], encoding: .utf8)) ?? "") : f[1]
            return done(await ui.addProvider(app))
        case "identity-domain-add":
            let f = arg.components(separatedBy: "|")
            ui.domainDraft = f[0]
            ui.domainProvider = f.count > 1 ? ui.config?.identityProviders.first { $0.name == f[1] }?.id : nil
            return done(await ui.addDomain(app))
        case "identity-domain-verify": return done(await ui.verifyDomain(arg, app))
        case "identity-scim": return done(await ui.setScim(["enabled": on(arg)], "Couldn't change SCIM", app))
        case "identity-scim-token":
            guard await ui.generateToken(app), let t = ui.newToken else { return "error \(ui.error ?? "")" }
            return "ok token=\(t)"
        case "identity-role-name":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2 else { return "error usage: identity-role-name <role>|<name>" }
            return done(await ui.setScim(["role_names": [f[0]: f[1]]], "Couldn't set the group name", app))
        case "identity-default-team":
            let f = arg.split(separator: " ").map(String.init)
            guard f.count == 2, let s = ui.config?.scim, let t = s.teams.first(where: { $0.key == f[0] }) else { return "error usage: identity-default-team <key> on|off" }
            let next = on(f[1]) ? s.defaultTeams + [t.teamId] : s.defaultTeams.filter { $0 != t.teamId }
            return done(await ui.setScim(["default_teams": next], "Couldn't change default teams", app))
        case "identity-mapping":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let t = ui.config?.scim.teams.first(where: { $0.key == f[0] }) else { return "error usage: identity-mapping <key>|<group name>" }
            return done(await ui.setMapping(t.teamId, f[1], app))
        case "identity-unlink-guest":
            guard let g = ui.config?.scim.guests.first(where: { $0.name == arg }) else { return "error no guest \(arg)" }
            return done(await ui.unlinkGuest(g.id, app))
        case "identity-override": return done(await ui.setScim(["override": on(arg)], "Couldn't change the override", app))
        case "identity-mcp":
            let f = arg.components(separatedBy: "|")
            guard f.count == 3, let p = ui.config?.identityProviders.first(where: { $0.name == f[0] }) else { return "error usage: identity-mcp <idp name>|<issuer>|on|off" }
            ui.mcpIssuers[p.id] = f[1]
            return done(await ui.setMcp(p.id, enabled: on(f[2]), app))
        case "identity-vendor":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2 else { return "error usage: identity-vendor <issuer>|on|off" }
            ui.vendorIssuer = f[0]
            return done(await ui.setVendor(on(f[1]), app))
        case "signin-sso":
            let other = OtherSignInUI.shared
            return await other.page("saml", server: app.connectForm.serverURL).map(\.absoluteString) ?? "error \(other.error ?? "")"
        default:
            return nil
        }
    }

    private func summary(_ ui: IdentityUI) -> String {
        guard let c = ui.config else { return "" }
        let domains = c.domains.map { "\($0.domain):\($0.verified ? "verified" : "pending")" }.joined(separator: ",")
        return "methods=[\(IdentityRules.summary(c.methods))] saml=\(c.samlEnabled) other_domains=\(c.allowOtherDomains) idps=\(c.identityProviders.map(\.name).joined(separator: ",")) domains=\(domains) scim=\(c.scim.enabled) provisioned=\(c.scim.provisioned) override=\(c.scim.overrideByName ?? "-") vendor=\(c.mcpVendor.enabled)"
    }
}
#endif
