import Testing
@testable import TangentKit

@MainActor @Test func issueAssigneesRespectSuspensionAndEveryPrivateTeamInTheSelection() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [
            ["id":"a", "name":"Ada"],
            ["id":"b", "name":"Bo"],
            ["id":"c", "name":"Cam", "active":false],
            ["id":"d", "name":"Dee"],
            ["id":"bot", "name":"Agent", "kind":"system"],
        ],
        "teams": [
            ["id":"p", "key":"PUB", "name":"Public"],
            ["id":"s", "key":"SEC", "name":"Security", "private":true],
            ["id":"f", "key":"FIN", "name":"Finance", "private":true],
            ["id":"x", "key":"NEW", "name":"New", "private":true],
        ],
        "team_members": [
            ["id":"1", "team_id":"s", "user_id":"a"],
            ["id":"2", "team_id":"s", "user_id":"b"],
            ["id":"3", "team_id":"s", "user_id":"c"],
            ["id":"4", "team_id":"f", "user_id":"b"],
            ["id":"5", "team_id":"f", "user_id":"d"],
        ],
        "issues": [
            ["id":"i", "team_id":"s", "title":"One", "state_id":"todo", "assignee_id":"c"],
            ["id":"j", "team_id":"f", "title":"Two", "state_id":"todo"],
        ],
    ], seq: 1)
    #expect(ws.assignablePeople(teams: ["p"]).map(\.id) == ["a", "b", "d"])
    #expect(ws.assignablePeople(teams: ["x"]).isEmpty)
    #expect(ws.assignablePeople(issues: ["i"]).map(\.id) == ["a", "b"])
    #expect(ws.assignablePeople(issues: ["i","j"]).map(\.id) == ["b"])
    #expect(ws.issues["i"]?.assigneeId == "c")
    var draft = IssueFields(teamId: "p")
    draft.assigneeId = "d"
    #expect(ws.move(draft, toTeam: "s").assigneeId == nil)
    #expect(ws.move(draft, toTeam: "f").assigneeId == "d")
    draft.assigneeId = "c"
    #expect(ws.move(draft, toTeam: "s").assigneeId == nil)
}

@MainActor @Test func sharingGrantsAssignmentOnlyForSelectedIssuesAndTheirChildren() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id":"a","name":"Ada"], ["id":"b","name":"Bo"], ["id":"g","name":"Gia","role":"guest"]],
        "teams": [["id":"s","key":"SEC","name":"Security","private":true], ["id":"p","key":"PUB","name":"Public"]],
        "team_members": [["id":"1","team_id":"s","user_id":"a"]],
        "issues": [
            ["id":"i","team_id":"s","title":"Shared","state_id":"todo"],
            ["id":"c","team_id":"s","title":"Child","state_id":"todo","parent_id":"i"],
            ["id":"j","team_id":"s","title":"Other","state_id":"todo"],
            ["id":"p","team_id":"p","title":"Public","state_id":"todo"]
        ],
        "issue_shares": [["id":"b1","issue_id":"i","user_id":"b"], ["id":"g1","issue_id":"i","user_id":"g"]]
    ], seq: 1)
    #expect(ws.assignablePeople(teams: ["s"]).map(\.id) == ["a"])
    #expect(ws.assignablePeople(issues: ["i","c"]).map(\.id) == ["a","b","g"])
    #expect(ws.assignablePeople(issues: ["i","p"]).map(\.id) == ["a","b"])
    #expect(ws.assignablePeople(issues: ["i","j"]).map(\.id) == ["a"])
    ws.apply(ops: [Op(seq: 2, entity: "issue_shares", id: "b1", kind: "delete", data: nil)])
    #expect(ws.assignablePeople(issues: ["c"]).map(\.id) == ["a","g"])
    ws.meId = "b"
    ws.replaceAll(entities: [
        "users": [["id":"a","name":"Ada"],["id":"b","name":"Bo"]],
        "teams": [["id":"s","key":"SEC","name":"Security","shared_only":true]],
        "issues": [["id":"i","team_id":"s","title":"Shared","state_id":"todo","shared_only":true]]
    ], seq: 3)
    #expect(ws.assignablePeople(issues: ["i"]).map(\.id) == ["b"])
}
