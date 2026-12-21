import Foundation
import Testing
@testable import TangentKit

/// Three teams, named so the two out of use sort first: Archive is retired, Attic is in
/// Recently deleted, Zebra is in use. I belong to all three.
@MainActor
private func pickerFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "email": "maya@tangent.local", "role": "admin", "active": true]],
        "teams": [
            ["id": "arc", "key": "ARC", "name": "Archive", "issue_seq": 0, "retired_at": "2026-11-01T00:00:00.000Z"],
            ["id": "att", "key": "ATT", "name": "Attic", "issue_seq": 0, "deleted_at": "2026-12-01T00:00:00.000Z"],
            ["id": "zeb", "key": "ZEB", "name": "Zebra", "issue_seq": 0],
        ],
        "team_members": [
            ["id": "m1", "team_id": "arc", "user_id": "u1"],
            ["id": "m2", "team_id": "att", "user_id": "u1"],
            ["id": "m3", "team_id": "zeb", "user_id": "u1"],
        ],
        "workflow_states": [
            ["id": "a-todo", "team_id": "arc", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "z-todo", "team_id": "zeb", "name": "Todo", "type": "unstarted", "position": 1],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func pickersOfferOnlyTeamsInUse() throws {
    let ws = try pickerFixture()
    #expect(ws.sortedTeams.map(\.id) == ["zeb"], "retired and deleted teams stay out of pickers")
    #expect(ws.allTeamsSorted.map(\.id) == ["arc", "att", "zeb"], "settings and lookups still see every team")
    // Settings still list the teams out of use.
    #expect(TeamRules.retired(ws).map(\.id) == ["arc"])
    #expect(TeamRules.recentlyDeleted(ws).map(\.id) == ["att"])
}

@MainActor @Test func newIssueDefaultsNeverPickATeamOutOfUse() throws {
    let ws = try pickerFixture()
    // A link without a team, opened on a retired or deleted team's page.
    let plain = try #require(NewIssueLink.parse(URL(string: "tangent://new?title=Hello")!))
    #expect(ws.resolve(plain)?.fields.teamId == "zeb")
    #expect(ws.resolve(plain, fallbackTeam: "arc")?.fields.teamId == "zeb")
    #expect(ws.resolve(plain, fallbackTeam: "att")?.fields.teamId == "zeb")
    // A link naming a retired team: left unresolved, the issue goes to a team in use.
    let named = try #require(NewIssueLink.parse(URL(string: "tangent://new?team=ARC&title=Hello")!))
    let r = try #require(ws.resolve(named))
    #expect(r.fields.teamId == "zeb" && r.unresolved.contains("team"))
    // A saved draft or this device's stash whose team went out of use reopens in one in use.
    var f = IssueFields(teamId: "arc")
    f.title = "Half a thought"
    f.stateId = "a-todo"
    let id = ws.saveIssueDraft(f)
    let draft = try #require(ws.drafts[id])
    let reopened = try #require(ws.fields(of: draft))
    #expect(reopened.teamId == "zeb" && reopened.title == "Half a thought" && reopened.stateId != "a-todo")
    ws.stashComposer(f)
    let stashed = try #require(ws.stashedComposer(), "the text is kept")
    #expect(stashed.teamId == "zeb" && stashed.title == "Half a thought" && stashed.stateId != "a-todo")
}

@MainActor @Test func theComposerStartsInATeamInUse() throws {
    let ws = try pickerFixture()
    // The page I am on, then my teams, then any team; a team out of use is skipped at each step.
    #expect(ws.composerTeam(preferring: ["arc"]) == "zeb")
    #expect(ws.composerTeam(preferring: ["att", nil, "zeb"]) == "zeb")
    #expect(ws.composerTeam() == "zeb")
    ws.replaceAll(entities: [
        "teams": [["id": "arc", "key": "ARC", "name": "Archive", "retired_at": "2026-11-01T00:00:00.000Z"],
                  ["id": "zeb", "key": "ZEB", "name": "Zebra"], ["id": "yak", "key": "YAK", "name": "Yak"]],
        "team_members": [["id": "m1", "team_id": "arc", "user_id": "u1"], ["id": "m3", "team_id": "zeb", "user_id": "u1"]],
    ], seq: 2)
    #expect(ws.composerTeam() == "zeb", "my team in use before another team")
    #expect(ws.composerTeam(preferring: ["yak"]) == "yak")
    ws.replaceAll(entities: ["teams": [["id": "arc", "key": "ARC", "name": "Archive", "retired_at": "2026-11-01T00:00:00.000Z"]]], seq: 3)
    #expect(ws.composerTeam(preferring: ["arc"]) == nil, "no team in use: no composer")
}

@MainActor @Test func groupingByTeamKeepsIssuesOfRetiredTeams() throws {
    let ws = try pickerFixture()
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true]],
        "teams": [["id": "arc", "key": "ARC", "name": "Archive", "retired_at": "2026-11-01T00:00:00.000Z"],
                  ["id": "att", "key": "ATT", "name": "Attic", "deleted_at": "2026-12-01T00:00:00.000Z"],
                  ["id": "zeb", "key": "ZEB", "name": "Zebra"]],
        "workflow_states": [["id": "a-done", "team_id": "arc", "name": "Done", "type": "completed", "position": 1]],
        "issues": [["id": "i1", "team_id": "arc", "number": 1, "title": "Old work", "state_id": "a-done"]],
    ], seq: 2)
    var display = DisplayOptions(grouping: .team)
    display.showEmptyGroups = true
    display.completed = .all
    let shown = ws.sections(IssueFilter(), display: display).map(\.id)
    #expect(shown == ["team:arc", "team:zeb"], "the retired team's issue stays; no empty group for the deleted team")
}
