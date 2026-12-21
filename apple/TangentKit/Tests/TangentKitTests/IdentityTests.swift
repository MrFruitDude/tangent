import Foundation
import Testing
@testable import TangentKit

/// `GET /api/identity` as the server answers it (trimmed from a test run).
private let identityJSON = #"""
{"saml_enabled": true, "allow_other_domains": false,
 "methods": {"email": false, "google": true, "passkey": true, "saml": true},
 "sp": {"entity_id": "https://tangent.example/auth/saml/metadata", "acs_url": "https://tangent.example/auth/saml/acs",
        "metadata_url": "https://tangent.example/auth/saml/metadata", "sign_in_url": "https://tangent.example/auth/saml"},
 "identity_providers": [{"id": "idp1", "name": "Acme Okta", "entity_id": "https://idp.acme.test/saml", "sso_url": "https://idp.acme.test/sso",
   "certificates": [{"sha256": "AB:CD:EF:01:23:45:67:89", "not_after": "2046-12-05T03:29:47Z"}], "metadata_url": null,
   "mcp": {"enabled": true, "issuer": "https://acme.okta.test"}, "created_at": "2027-01-15T10:01:00.000Z", "updated_at": "2027-01-15T10:01:00.000Z",
   "domains": ["acme.test"]}],
 "domains": [
   {"domain": "acme.test", "idp_id": "idp1", "verified": true, "verified_at": "2027-01-15T10:01:00.000Z", "checked_at": "2027-01-15T10:01:00.000Z",
    "check_error": null, "created_at": "2027-01-15T10:01:00.000Z", "record": {"type": "TXT", "name": "acme.test", "value": "tangent-domain-verification=abc"}},
   {"domain": "beta.test", "idp_id": null, "verified": false, "verified_at": null, "checked_at": null, "check_error": null,
    "created_at": "2027-01-15T10:01:00.000Z", "record": {"type": "TXT", "name": "beta.test", "value": "tangent-domain-verification=def"}}],
 "scim": {"enabled": true, "base_url": "https://tangent.example/scim/v2", "token_set": true,
   "role_groups": [{"role": "owner", "group_name": "tangent-owners", "linked": false, "linked_name": null, "members": 0},
                   {"role": "admin", "group_name": "Okta Admins", "linked": true, "linked_name": "Okta Admins", "members": 2},
                   {"role": "guest", "group_name": "tangent-guests", "linked": false, "linked_name": null, "members": 0}],
   "default_teams": ["t1"], "override_by": "u1", "override_by_name": "Ada Admin",
   "teams": [{"team_id": "t1", "key": "TNG", "name": "Tangent", "private": false, "group_mapping": "eng-all", "linked": true, "linked_group": "eng-all"},
             {"team_id": "t2", "key": "OPS", "name": "Operations", "private": false, "group_mapping": "okta-ops", "linked": false, "linked_group": null}],
   "guests": [{"id": "g1", "name": "Gwen", "email": "gwen@example.com", "provisioned": false, "unlinked": true}], "provisioned": 4},
 "mcp_vendor": {"enabled": false, "issuer": null, "tenant_id": "7f1c"},
 "token_endpoint": "https://tangent.example/oauth/token"}
"""#

@Test func identityConfigDecodesTheServersAnswer() throws {
    let c = try IdentityAPI.decoder.decode(IdentityConfig.self, from: Data(identityJSON.utf8))
    #expect(c.samlEnabled && !c.allowOtherDomains)
    #expect(c.methods == LoginMethods(email: false))
    #expect(c.sp.acsUrl == "https://tangent.example/auth/saml/acs")
    #expect(c.identityProviders[0].mcp.issuer == "https://acme.okta.test")
    #expect(c.domains.map(\.verified) == [true, false])
    #expect(c.scim.roleGroups[1].linked && c.scim.teams[0].groupMapping == "eng-all")
    #expect(c.mcpVendor.tenantId == "7f1c")
    #expect(c.token == nil)
}

@Test func loginMethodsToggleButNeverToNone() {
    let all = LoginMethods()
    #expect(IdentityRules.summary(all) == "Every method is allowed")
    let noEmail = IdentityRules.toggled(all, "email", false)
    #expect(noEmail == LoginMethods(email: false))
    #expect(IdentityRules.summary(noEmail!) == "Google, Passkey, SAML single sign-on")
    let one = LoginMethods(email: false, google: false, passkey: false, saml: true)
    #expect(IdentityRules.toggled(one, "saml", false) == nil, "the last method can't be turned off")
    #expect(IdentityRules.toggled(all, "fax", true) == nil)
    #expect(IdentityAPI.methodsBody(one)["methods"] as? [String: Bool] == ["email": false, "google": false, "passkey": false, "saml": true])
}

@Test func domainsReadAsTheirRowsShowThem() throws {
    let c = try IdentityAPI.decoder.decode(IdentityConfig.self, from: Data(identityJSON.utf8))
    let (acme, beta) = (c.domains[0], c.domains[1])
    #expect(IdentityRules.domainStatus(acme) == "Verified")
    #expect(IdentityRules.domainStatus(beta) == "Waiting for the TXT record")
    #expect(IdentityRules.domainDetail(acme, idps: c.identityProviders, samlOn: true) == "Signs in with Acme Okta")
    #expect(IdentityRules.domainDetail(acme, idps: c.identityProviders, samlOn: false) == "Tied to Acme Okta; SAML is off")
    #expect(IdentityRules.domainDetail(beta, idps: c.identityProviders, samlOn: true).hasPrefix("Add a TXT record named beta.test"))
    #expect(IdentityRules.normalizedDomain(" @Acme.Test. ") == "acme.test")
    #expect(IdentityRules.normalizedDomain("localhost") == nil)
    #expect(IdentityRules.normalizedDomain("bad_domain.com") == nil)
    #expect(IdentityRules.normalizedDomain("-x.com") == nil)
    #expect(IdentityRules.ssoSummary(c) == "1 identity provider · SAML on · SCIM on")
}

@Test func scimRowsExplainLinksRolesAndTheOverride() throws {
    let c = try IdentityAPI.decoder.decode(IdentityConfig.self, from: Data(identityJSON.utf8))
    #expect(IdentityRules.roleTitle("admin") == "Admins")
    #expect(IdentityRules.roleDetail(c.scim.roleGroups[1]) == "Linked as Okta Admins · 2 members. Rename it in your identity provider.")
    #expect(IdentityRules.roleDetail(c.scim.roleGroups[0]) == "Push a group with this name to grant the role.")
    #expect(IdentityRules.teamDetail(c.scim.teams[0]).hasPrefix("Linked to eng-all"))
    #expect(IdentityRules.teamDetail(c.scim.teams[1]) == "Links when the group okta-ops is pushed")
    #expect(IdentityRules.overrideDetail(c.scim) == "On: Ada Admin can suspend people by hand.")
    #expect(IdentityRules.certificateDetail(c.identityProviders[0].certificates[0]) == "SHA-256 AB:CD:EF:01… · valid until 2046-12-05")
    #expect(IdentitySection.allCases.map(\.title) == ["Authentication methods", "SAML single sign-on", "Domains", "SCIM provisioning", "AI clients (MCP)"])
    #expect(SecurityPages.workspace(isAdmin: true) == [.authentication, .ipRestrictions])
}

@Test func theConnectScreenOffersSingleSignOnWhenTheServerDoes() throws {
    let m = try JSONDecoder().decode(SignInMethods.self, from: Data(#"{"email":true,"google":false,"passkey":true,"passkey_page":"/auth/passkey","google_start":null,"saml":true,"saml_start":"/auth/saml"}"#.utf8))
    #expect(m.saml == true && m.samlStart == "/auth/saml")
    #expect(SecurityRules.methodName("saml") == "Single sign-on")
}

// Wave 19 fixes.

/// SEC-11: "Continue with single sign-on" appears only when `/api/auth/methods` lists SAML as
/// on, with its start page; a server without SAML (the key missing, or false) shows none.
@Test func singleSignOnIsOfferedOnlyWhenTheServerListsIt() throws {
    let decode = { (s: String) in try JSONDecoder().decode(SignInMethods.self, from: Data(s.utf8)) }
    #expect(try decode(#"{"email":true,"google":false,"passkey":true,"saml":true,"saml_start":"/auth/saml"}"#).offersSingleSignOn)
    #expect(try !decode(#"{"email":true,"google":false,"passkey":true}"#).offersSingleSignOn, "no saml key: SAML is off")
    #expect(try !decode(#"{"email":true,"google":false,"passkey":true,"saml":false,"saml_start":"/auth/saml"}"#).offersSingleSignOn)
    #expect(try !decode(#"{"email":true,"google":false,"passkey":true,"saml":true}"#).offersSingleSignOn, "nothing to open")
}

/// SEC-15: while a role group is linked, the Members page's role menus are off, with the reason.
@Test func linkedRoleGroupsLockRolesWithAReason() throws {
    let c = try IdentityAPI.decoder.decode(IdentityConfig.self, from: Data(identityJSON.utf8))
    #expect(IdentityRules.rolesLockedReason(c) == "Roles come from your identity provider's role groups (Okta Admins). Change them there.")
    var none = c
    none.scim.roleGroups = c.scim.roleGroups.map { var g = $0; g.linked = false; return g }
    #expect(IdentityRules.rolesLockedReason(none) == nil)
    var off = c
    off.scim.enabled = false
    #expect(IdentityRules.rolesLockedReason(off) == nil, "SCIM off: nothing is linked")
    #expect(IdentityRules.rolesLockedReason(nil) == nil, "not an admin: no config, nothing to lock")
}

/// SEC-14: a team whose members come from the identity provider offers no Join, Leave, Add or
/// Remove on any surface (the apps read `idp_group` from the synced team row).
@MainActor
@Test func teamsTheIdentityProviderManagesOfferNoJoinOrLeave() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "me", "name": "Ada", "role": "admin", "color": "#000"], ["id": "u2", "name": "Bo", "role": "member", "color": "#000"]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering", "idp_group": "eng-all"],
                  ["id": "ops", "key": "OPS", "name": "Operations", "idp_group": "okta-ops"],
                  ["id": "web", "key": "WEB", "name": "Web"]],
        "team_members": [["id": "m1", "team_id": "eng", "user_id": "me"], ["id": "m2", "team_id": "eng", "user_id": "u2"], ["id": "m3", "team_id": "web", "user_id": "me"]],
    ], seq: 1)
    ws.meId = "me"
    let eng = ws.teams["eng"]!, ops = ws.teams["ops"]!, web = ws.teams["web"]!
    #expect(eng.idpGroup == "eng-all" && web.idpGroup == nil)
    #expect(TeamRules.managedByIdentityProvider(eng) && !TeamRules.managedByIdentityProvider(web))
    #expect(!TeamRules.mayLeave(ws, team: eng) && TeamRules.mayLeave(ws, team: web))
    #expect(!TeamRules.mayJoin(ws, team: ops), "even an admin can't join a managed team by hand")
    #expect(!TeamRules.mayAddOthers(ws, team: eng) && TeamRules.mayAddOthers(ws, team: web))
    #expect(!TeamRules.mayRemove(ws, team: eng, member: ws.teamMembers["m2"]!))
    #expect(TeamRules.managedNote == "Managed by your identity provider")
    // The writes refuse too, so no path sends what the server would refuse.
    ws.leaveTeam("eng")
    ws.joinTeam("ops")
    #expect(ws.addMembers(["u2"], to: ["ops", "web"]) == 1, "only Web")
    #expect(ws.pendingCount == 1)
}
