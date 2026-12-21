import Foundation
import Testing
@testable import TangentKit

// RLS-04, RLS-05, RLS-10, RLS-15, RLS-16 (`Releases+Automation.swift`): who edits a pipeline,
// carrying open issues forward, path filters, release status automations and access keys.

@MainActor
private func fixture(me role: String = "member") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let ts: JSON = "2026-12-01T00:00:00.000Z"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": .string(role)], ["id": "u2", "name": "Ben", "role": "member"]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering"], ["id": "web", "key": "WEB", "name": "Web"]],
        "team_members": [
            ["id": "m1", "team_id": "eng", "user_id": "u1", "role": "owner", "created_at": ts],
            ["id": "m2", "team_id": "web", "user_id": "u1", "role": "member", "created_at": ts],
        ],
        "workflow_states": [
            ["id": "eng-todo", "team_id": "eng", "name": "Todo", "type": "unstarted", "position": 0],
            ["id": "eng-done", "team_id": "eng", "name": "Done", "type": "completed", "position": 1],
            ["id": "web-done", "team_id": "web", "name": "Shipped", "type": "completed", "position": 1],
        ],
        "release_pipelines": [
            ["id": "ios", "name": "iOS", "type": "scheduled", "team_ids": ["eng"], "carry_over": true, "path_filters": ["apps/ios/**"], "created_at": ts],
            ["id": "mobile", "name": "Mobile", "type": "scheduled", "team_ids": ["eng", "web"], "carry_over": false, "created_at": ts],
            ["id": "site", "name": "Site", "type": "continuous", "team_ids": [], "created_at": ts],
        ],
        "release_status_rules": [
            ["id": "rule1", "team_id": "eng", "state_id": "eng-done", "pipeline_ids": ["ios"], "enabled": true, "created_at": ts],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func onlyAdminsOrOwnersOfEveryLinkedTeamEditAPipeline() throws {
    let ws = try fixture()
    #expect(ws.canEditPipeline("ios", permissions: nil), "Maya owns ENG, the only linked team")
    #expect(!ws.canEditPipeline("mobile", permissions: nil), "she doesn't own WEB")
    #expect(!ws.canEditPipeline("site", permissions: nil), "no teams: admins (the default permission)")
    let admin = try fixture(me: "admin")
    #expect(admin.canEditPipeline("mobile", permissions: nil) && admin.canEditPipeline("site", permissions: nil))
    let guest = try fixture(me: "guest")
    #expect(!guest.canEditPipeline("ios", permissions: nil))
    // Linking a team she doesn't own would lock her out: the picker offers only her own teams.
    #expect(ws.linkableTeams(for: "ios").map(\.id) == ["eng"])
    #expect(admin.linkableTeams(for: "ios").map(\.id) == ["eng", "web"])
    ws.setPipelineTeams("ios", ["eng"])
    #expect(ws.store.outbox().isEmpty, "nothing changed, nothing sent")
}

@MainActor @Test func carryOverIsAScheduledPipelineSetting() throws {
    let ws = try fixture()
    #expect(ws.releasePipelines["ios"]?.carryOver == true)
    #expect(ws.releasePipelines["mobile"]?.carryOver == false)
    #expect(ws.releasePipelines["site"]?.carryOver == false)
    ws.setCarryOver("site", true)
    #expect(ws.store.outbox().isEmpty, "continuous pipelines have no next release")
    ws.setCarryOver("ios", false)
    #expect(ws.store.outbox().map { "\($0.entity) \($0.kind)" } == ["release_pipelines update"])
}

@MainActor @Test func pathFiltersParseFromText() throws {
    #expect(ReleasePipeline.pathFilters(from: " apps/ios/**,\n!apps/ios/docs/**\n\napps/ios/**  ") == ["apps/ios/**", "!apps/ios/docs/**"])
    #expect(ReleasePipeline.pathFilters(from: "  ") == [])
    let ws = try fixture()
    #expect(ws.releasePipelines["ios"]?.pathFilters == ["apps/ios/**"])
    #expect(ws.releasePipelines["ios"]?.pathFilterText == "apps/ios/**")
    ws.setPathFilters("ios", "apps/ios/**")
    #expect(ws.store.outbox().isEmpty)
    ws.setPathFilters("ios", "apps/ios/**, packages/shared/**")
    #expect(ws.releasePipelines["ios"]?.pathFilters == ["apps/ios/**", "packages/shared/**"])
    #expect(ReleasePipeline.matches("apps/ios/**", "apps/ios/App/Main.swift"))
    #expect(!ReleasePipeline.matches("apps/ios/**", "apps/web/index.ts"))
    #expect(ReleasePipeline.matches("**/*.swift", "Main.swift"))
}

@MainActor @Test func releaseStatusRulesBelongToTeams() throws {
    let ws = try fixture()
    let rules = ws.releaseStatusRules(team: "eng")
    #expect(rules.map(\.id) == ["rule1"])
    #expect(ws.releaseRuleSummary(rules[0]) == "When a release in iOS completes, move to Done")
    #expect(ws.releaseStatusRules(team: "web").isEmpty)
    #expect(ws.mayEditReleaseRules(team: "eng"))
    let id = ws.createReleaseRule(team: "web", stateId: "web-done", pipelineIds: [])
    #expect(id != nil)
    #expect(ws.releaseRuleSummary(ws.releaseStatusRules(team: "web")[0]) == "When a release in any pipeline completes, move to Shipped")
    #expect(ws.createReleaseRule(team: "web", stateId: "eng-done", pipelineIds: []) == nil, "a status of another team")
    ws.updateReleaseRule("rule1", pipelineIds: ["ios", "mobile"])
    #expect(ws.releaseStatusRules(team: "eng")[0].pipelineIds == ["ios", "mobile"])
    ws.deleteReleaseRule("rule1")
    let outbox = ws.store.outbox().map { "\($0.entity) \($0.kind)" }
    #expect(outbox == ["release_status_rules create", "release_status_rules update", "release_status_rules delete"])
}

@Test func accessKeysDecodeFromTheServer() throws {
    let json = Data(#"{"keys":[{"id":"k1","pipeline_id":"ios","name":"GitHub Actions","prefix":"tangent_rel_ab12…","creator_id":"u1","created_at":"2026-12-10T10:00:00.000Z","last_used_at":null}]}"#.utf8)
    let keys = try JSONDecoder().decode(PipelineKeyList.self, from: json).keys
    #expect(keys.map(\.name) == ["GitHub Actions"])
    #expect(keys[0].prefix.hasPrefix("tangent_rel_"))
    #expect(keys[0].lastUsedAt == nil)
    let made = try JSONDecoder().decode(NewPipelineKey.self, from: Data(#"{"key":"tangent_rel_secret","row":{"id":"k2","pipeline_id":"ios","name":"CI","prefix":"tangent_rel_secr…","created_at":"2026-12-10T10:00:00.000Z"}}"#.utf8))
    #expect(made.key == "tangent_rel_secret" && made.row.id == "k2")
}

// MARK: Wave 26 fixes

/// Maya (u1) owns ENG (unless `engRole` says otherwise) and is a member of WEB; OPS keeps its
/// settings with owners (unless `opsOwnerOnly` is false) and has no members; OLD is retired.
@MainActor
private func teamsFixture(me role: String = "member", engRole: String = "owner", opsOwnerOnly: Bool = true) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let ts: JSON = "2026-12-01T00:00:00.000Z"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": .string(role)]],
        "teams": [
            ["id": "eng", "key": "ENG", "name": "Engineering"], ["id": "web", "key": "WEB", "name": "Web"],
            ["id": "ops", "key": "OPS", "name": "Ops", "owner_only_config": .bool(opsOwnerOnly)],
            ["id": "old", "key": "OLD", "name": "Old", "retired_at": ts],
        ],
        "team_members": [
            ["id": "m1", "team_id": "eng", "user_id": "u1", "role": .string(engRole), "created_at": ts],
            ["id": "m2", "team_id": "web", "user_id": "u1", "role": "member", "created_at": ts],
            ["id": "m3", "team_id": "old", "user_id": "u1", "role": "owner", "created_at": ts],
        ],
        "workflow_states": [
            ["id": "eng-todo", "team_id": "eng", "name": "Todo", "type": "unstarted", "position": 0],
            ["id": "web-done", "team_id": "web", "name": "Shipped", "type": "completed", "position": 1],
        ],
        "issues": [
            ["id": "i-eng", "team_id": "eng", "number": 1, "title": "Eng work", "state_id": "eng-todo", "created_at": ts],
            ["id": "i-web", "team_id": "web", "number": 1, "title": "Web work", "state_id": "web-done", "created_at": ts],
        ],
        "release_pipelines": [
            ["id": "ios", "name": "iOS", "type": "scheduled", "team_ids": ["eng"], "created_at": ts],
            ["id": "mobile", "name": "Mobile", "type": "scheduled", "team_ids": ["eng", "web"], "created_at": ts],
            ["id": "site", "name": "Site", "type": "continuous", "team_ids": [], "created_at": ts],
        ],
    ], seq: 1)
    return ws
}

/// Release automations are team settings like the team's others (MEM-11), as the server checks:
/// anyone but guests who sees the team, owners only when the team keeps settings with owners,
/// nobody on a retired team.
@MainActor @Test func releaseRulesFollowTheTeamSettingsRule() throws {
    let ws = try teamsFixture()
    #expect(ws.mayEditReleaseRules(team: "web"), "a member of WEB")
    #expect(!ws.mayEditReleaseRules(team: "ops"), "OPS keeps its settings with owners")
    #expect(try teamsFixture(opsOwnerOnly: false).mayEditReleaseRules(team: "ops"), "a non-member who sees the team may, like the server")
    #expect(!ws.mayEditReleaseRules(team: "old"), "retired: read-only, even for its owner")
    #expect(try teamsFixture(me: "admin").mayEditReleaseRules(team: "ops"))
    #expect(!(try teamsFixture(me: "guest").mayEditReleaseRules(team: "web")))
}

/// RLS-04: team owners make pipelines for the teams they own; those who manage pipelines make
/// teamless ones. The Mac's New pipeline follows these.
@MainActor @Test func teamOwnersCreatePipelinesForTheirTeams() throws {
    let ws = try teamsFixture()
    #expect(!ws.canManagePipelines(nil))
    #expect(ws.canCreatePipeline(permissions: nil), "Maya owns ENG")
    #expect(ws.pipelineCreationTeams(permissions: nil).map(\.id) == ["eng"], "not the retired team she owns")
    #expect(ws.defaultPipelineTeams(permissions: nil) == ["eng"])
    #expect(ws.mayCreatePipeline(teamIds: ["eng"], permissions: nil))
    #expect(!ws.mayCreatePipeline(teamIds: ["eng", "web"], permissions: nil), "she doesn't own WEB")
    #expect(!ws.mayCreatePipeline(teamIds: [], permissions: nil), "teamless pipelines are for admins")
    let id = ws.createPipeline(name: "API", type: .continuous, teamIds: ws.defaultPipelineTeams(permissions: nil))
    #expect(ws.releasePipelines[id]?.teamIds == ["eng"])
    #expect(ws.store.outbox().last?.data["team_ids"] == .array(["eng"]))
    let admin = try teamsFixture(me: "admin")
    #expect(admin.canCreatePipeline(permissions: nil) && admin.defaultPipelineTeams(permissions: nil).isEmpty)
    #expect(admin.pipelineCreationTeams(permissions: nil).map(\.id) == ["eng", "ops", "web"], "active teams only")
    #expect(!(try teamsFixture(engRole: "member").canCreatePipeline(permissions: nil)), "owns no active team")
    #expect(!(try teamsFixture(me: "guest").canCreatePipeline(permissions: nil)))
}

/// RLS-04: linked teams feed suggestions: adding an issue to a release lists the pipelines linked
/// to its team first.
@MainActor @Test func pipelinesLinkedToTheIssuesTeamAreSuggestedFirst() throws {
    let ws = try teamsFixture()
    let eng = ws.pipelinesForAdding(issue: "i-eng")
    #expect(eng.suggested.map(\.name) == ["iOS", "Mobile"])
    #expect(eng.others.map(\.name) == ["Site"])
    let web = ws.pipelinesForAdding(issue: "i-web")
    #expect(web.suggested.map(\.name) == ["Mobile"])
    #expect(web.others.map(\.name) == ["iOS", "Site"])
    #expect(ws.pipelinesForAdding(issue: "missing").suggested.isEmpty)
}

/// The kit's matcher (path filter previews) is linear too: these finish at once.
@Test func pathFilterPreviewsDontBacktrack() {
    let start = Date()
    #expect(!ReleasePipeline.matches(String(repeating: "*a", count: 30) + "b", String(repeating: "a", count: 120)))
    #expect(!ReleasePipeline.matches(String(repeating: "**/", count: 30) + "x", String(repeating: "d/", count: 200) + "y"))
    #expect(ReleasePipeline.matches("a**b", "a/x/y/b") && ReleasePipeline.matches("docs/**/README.md", "docs/README.md"))
    #expect(ReleasePipeline.matches("apps/web/", "apps/web/a.ts") && !ReleasePipeline.matches("src/*", "src/a/b"))
    #expect(Date().timeIntervalSince(start) < 2)
}
