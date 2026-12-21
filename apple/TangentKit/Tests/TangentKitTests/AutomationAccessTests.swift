import Foundation
import Testing
@testable import TangentKit

/// Maya (member; owner of APP), Ada (admin), Ola (suspended member), the public team ENG, the
/// private team SEC, and automations with access settings as the server syncs them.
@MainActor
private func accessFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true], ["id": "u2", "name": "Ada", "role": "admin", "active": true],
                  ["id": "u3", "name": "Ola", "role": "member", "active": false]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering"], ["id": "app", "key": "APP", "name": "Apps"],
                  ["id": "sec", "key": "SEC", "name": "Secret", "private": true]],
        "team_members": [["id": "m1", "team_id": "eng", "user_id": "u1", "role": "member"], ["id": "m2", "team_id": "app", "user_id": "u1", "role": "owner"],
                         ["id": "m3", "team_id": "sec", "user_id": "u2", "role": "member"]],
        "automations": [
            ["id": "a1", "name": "Plain", "team_id": "eng", "enabled": true, "draft": false, "owner_id": "u2", "trigger": ["type": "webhook"]],
            ["id": "a2", "name": "Admins", "team_id": "app", "enabled": true, "draft": false, "owner_id": "u2", "editors": "admins", "trigger": ["type": "webhook"],
             "capabilities": ["reasoning": "high", "web": true, "code": "write", "synced_threads": true, "sources": ["email"], "outside_trigger": false, "admin": true]],
            ["id": "a3", "name": "Mine", "team_id": "eng", "enabled": true, "draft": false, "owner_id": "u2", "editors": "owner", "trigger": ["type": "webhook"]],
            ["id": "a4", "name": "Orphan", "team_id": "eng", "enabled": true, "draft": false, "owner_id": "u3", "editors": "owner", "trigger": ["type": "webhook"]],
            ["id": "a5", "name": "Ws admins", "team_id": .null, "enabled": true, "draft": false, "owner_id": "u2", "editors": "admins", "trigger": ["type": "webhook"]],
        ],
    ], seq: 10)
    ws.meId = "u1"
    return ws
}

@MainActor
@Test func capabilitiesDecodeWithDefaultsAndRoundTrip() throws {
    let ws = try accessFixture()
    let plain = try #require(ws.automation("a1"))
    #expect(plain.editors == .everyone)
    #expect(plain.capabilities == AutomationCapabilities())
    #expect(plain.capabilities.reasoning == .auto && !plain.capabilities.web && plain.capabilities.code == .none && plain.capabilities.outsideTrigger)
    let a = try #require(ws.automation("a2"))
    #expect(a.editors == .admins)
    #expect(a.capabilities == AutomationCapabilities(reasoning: .high, web: true, code: .write, syncedThreads: true, sources: ["email"], outsideTrigger: false, admin: true))
    #expect(AutomationCapabilities(a.capabilities.json) == a.capabilities, "what the editor sends is what the server stores")
    #expect(AutomationAccessRules.summary(a.capabilities) == ["Reasoning High", "Web on", "Code Read & write", "Synced threads on", "Sources email", "Outside trigger off", "Admin on"])
}

@MainActor
@Test func whoCanEditFollowsTheAutomationsOwnSetting() throws {
    let ws = try accessFixture()
    // Everyone: Maya manages ENG's automations, so she edits.
    #expect(AutomationAccessRules.mayEdit(ws, automation: try #require(ws.automation("a1")), permissions: nil))
    // Admins and team owners: Maya owns APP.
    #expect(AutomationAccessRules.editRefusal(ws, automation: try #require(ws.automation("a2"))) == nil)
    #expect(AutomationAccessRules.editRefusal(ws, automation: try #require(ws.automation("a5"))) == "Only workspace admins can edit this automation.")
    // Only the owner (Ada): Maya can't; Ada can; an inactive owner's automation falls to admins.
    #expect(AutomationAccessRules.editRefusal(ws, automation: try #require(ws.automation("a3"))) == "Only this automation's owner can edit it.")
    #expect(!AutomationAccessRules.mayEdit(ws, automation: try #require(ws.automation("a3")), permissions: nil))
    #expect(AutomationAccessRules.editRefusal(ws, automation: try #require(ws.automation("a4"))) != nil)
    ws.meId = "u2"
    #expect(AutomationAccessRules.editRefusal(ws, automation: try #require(ws.automation("a3"))) == nil)
    #expect(AutomationAccessRules.editRefusal(ws, automation: try #require(ws.automation("a4"))) == nil)
    #expect(AutomationAccessRules.editRefusal(ws, automation: try #require(ws.automation("a5"))) == nil)
    #expect(AutomationAccessRules.mayGrantAdmin(ws))
    ws.meId = "u1"
    #expect(!AutomationAccessRules.mayGrantAdmin(ws))
}

@MainActor
@Test func teamAccessDefaultsFollowTheAutomationsPlace() throws {
    let ws = try accessFixture()
    #expect(AutomationAccessRules.defaultTeams(ws, teamId: nil) == ["app", "eng"])
    #expect(AutomationAccessRules.defaultTeams(ws, teamId: "eng") == ["app", "eng"])
    #expect(AutomationAccessRules.defaultTeams(ws, teamId: "sec") == ["sec"])
    #expect(AutomationAccessRules.defaultTitle(ws, teamId: "eng") == "All public teams")
    #expect(AutomationAccessRules.defaultTitle(ws, teamId: "sec") == "Secret only (private team)")
}

@MainActor
@Test func codeAccessAndTrustedSourcesFollowTheWorkspaceSettings() throws {
    var s = AutomationSettings(enabled: true)
    #expect(AutomationAccessRules.codeProblem(s, .none) == nil)
    #expect(AutomationAccessRules.codeProblem(s, .read)?.contains("choose the repositories") == true)
    s.codeRepos = ["acme/app"]
    #expect(AutomationAccessRules.codeProblem(s, .write) == nil)
    s.externalSources = [AutomationSource(id: "slack", name: "Slack"), AutomationSource(id: "email", name: "Email")]
    #expect(AutomationAccessRules.sourceChoices(s).isEmpty, "nothing trusted yet")
    s.trustedSources = ["email"]
    #expect(AutomationAccessRules.sourceChoices(s).map(\.name) == ["Email"])
    let decoded = try JSONDecoder.snake.decode(AutomationSettings.self, from: Data(#"{"enabled": true, "teams": null, "can_manage_settings": true, "can_create_workspace": true, "limits": {"per_team": 100, "workspace": 500, "drafts_per_person": 100, "name": 64, "description": 255, "conditions": 8}, "pr_repos": ["acme/app"], "code_repos": ["acme/app"], "trusted_sources": ["email"], "external_sources": [{"id": "email", "name": "Email"}], "can_manage_sources": false}"#.utf8))
    #expect(decoded.codeRepos == ["acme/app"] && decoded.trustedSources == ["email"] && decoded.externalSources?.first?.name == "Email" && decoded.canManageSources == false)
    // An older server without these fields still decodes.
    let old = try JSONDecoder.snake.decode(AutomationSettings.self, from: Data(#"{"enabled": true, "teams": null, "can_manage_settings": true, "can_create_workspace": true, "limits": {"per_team": 100, "workspace": 500, "drafts_per_person": 100, "name": 64, "description": 255, "conditions": 8}, "pr_repos": []}"#.utf8))
    #expect(old.codeRepos == nil && old.trustedSources == nil)
}

@MainActor
@Test func changingCapabilitiesMakesSomeoneElsesAutomationYours() throws {
    let ws = try accessFixture()
    let a = try #require(ws.automation("a1"))
    #expect(AutomationOwnership.decision(ws, automation: a, changes: ["capabilities": AutomationCapabilities(web: true).json]) != .save)
    #expect(AutomationOwnership.decision(ws, automation: a, changes: ["editors": "owner"]) == .save, "who can edit isn't what it does")
}

private extension JSONDecoder {
    static var snake: JSONDecoder { let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase; return d }
}

@Test func hostedDraftRepositoryIsExplicitAndClearsWhenCodeIsDisabled() throws {
    let unconfigured = AutomationCapabilities(["code": "write"])
    #expect(unconfigured.codingRepo == nil)
    var c = AutomationCapabilities(["code":"write", "coding_repo":"studio/web", "outside_trigger": false])
    #expect(c.codingRepo == "studio/web")
    #expect(AutomationCapabilities(c.json) == c)
    c.code = .read
    #expect(c.codingRepo == "studio/web")
    c.code = .none
    #expect(c.codingRepo == nil)
    c.code = .write
    #expect(c.codingRepo == nil)
    #expect(AutomationCapabilities(c.json).codingRepo == nil)
}
