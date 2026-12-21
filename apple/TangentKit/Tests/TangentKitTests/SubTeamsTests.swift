import Foundation
import Testing
@testable import TangentKit

/// ENG (Ada owns it) has sub-teams WEB (Wes) and API; WEB has UI below it. OPS stands alone.
/// SEC is private with a restricted sub-team RED and a private sub-team BLUE; Ada is in SEC.
@MainActor
private func fixture(me: String = "ada") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    let state = { (id: String, team: String, name: String, type: String, pos: Double) -> Row in
        ["id": .string(id), "team_id": .string(team), "name": .string(name), "type": .string(type), "position": .number(pos)]
    }
    ws.replaceAll(entities: [
        "users": [
            ["id": "ada", "name": "Ada", "role": "member", "active": true, "kind": "person"],
            ["id": "wes", "name": "Wes", "role": "member", "active": true, "kind": "person"],
            ["id": "ola", "name": "Ola", "role": "member", "active": true, "kind": "person"],
        ],
        "teams": [
            ["id": "eng", "key": "ENG", "name": "Engineering"],
            ["id": "web", "key": "WEB", "name": "Web", "parent_team_id": "eng", "inherit_workflow": true],
            ["id": "api", "key": "API", "name": "API", "parent_team_id": "eng"],
            ["id": "ui", "key": "UI", "name": "Interface", "parent_team_id": "web"],
            ["id": "ops", "key": "OPS", "name": "Ops"],
            ["id": "sec", "key": "SEC", "name": "Security", "private": true],
            ["id": "red", "key": "RED", "name": "Red team", "private": true, "parent_team_id": "sec", "subteam_access": "restricted"],
            ["id": "blue", "key": "BLU", "name": "Blue team", "private": true, "parent_team_id": "sec", "subteam_access": "private"],
        ],
        "team_members": [
            ["id": "m1", "team_id": "eng", "user_id": "ada", "role": "owner"],
            ["id": "m2", "team_id": "web", "user_id": "ada", "role": "member"],
            ["id": "m3", "team_id": "ui", "user_id": "ada", "role": "member"],
            ["id": "m4", "team_id": "eng", "user_id": "wes", "role": "member"],
            ["id": "m5", "team_id": "web", "user_id": "wes", "role": "owner"],
            ["id": "m6", "team_id": "api", "user_id": "ada", "role": "owner"],
            ["id": "m7", "team_id": "sec", "user_id": "ada", "role": "member"],
            ["id": "m8", "team_id": "ops", "user_id": "ola", "role": "owner"],
        ],
        "workflow_states": [
            state("e-todo", "eng", "Todo", "unstarted", 1), state("e-prog", "eng", "In Progress", "started", 2), state("e-done", "eng", "Done", "completed", 3),
            // WEB mirrors ENG's workflow.
            state("w-todo", "web", "Todo", "unstarted", 1).merging(["inherited_from": "e-todo"]) { a, _ in a },
            state("w-prog", "web", "In Progress", "started", 2).merging(["inherited_from": "e-prog"]) { a, _ in a },
            state("w-done", "web", "Done", "completed", 3).merging(["inherited_from": "e-done"]) { a, _ in a },
            // UI and API have their own, with a status ENG lacks.
            state("u-todo", "ui", "Todo", "unstarted", 1), state("u-qa", "ui", "QA", "started", 2), state("u-done", "ui", "Done", "completed", 3),
            state("a-todo", "api", "To do", "unstarted", 1), state("a-done", "api", "Done", "completed", 2),
            state("o-todo", "ops", "Todo", "unstarted", 1),
        ],
        "labels": [
            ["id": "l-bug", "team_id": "eng", "name": "Bug", "color": "#f00"],
            ["id": "l-ui-bug", "team_id": "ui", "name": "bug", "color": "#f00"],
            ["id": "l-pixel", "team_id": "ui", "name": "Pixel", "color": "#0f0"],
            ["id": "l-ops", "team_id": "ops", "name": "Pager", "color": "#00f"],
            ["id": "l-all", "name": "Customer", "color": "#999"],
        ],
        "templates": [
            ["id": "t-eng", "team_id": "eng", "name": "Bug report", "fields": ["state_id": "e-prog"]],
            ["id": "t-ops", "team_id": "ops", "name": "Incident"],
        ],
        "issues": [
            ["id": "i1", "team_id": "eng", "number": 1, "state_id": "e-prog", "title": "Parent work"],
            ["id": "i2", "team_id": "web", "number": 1, "state_id": "w-prog", "title": "Web work"],
            ["id": "i3", "team_id": "ui", "number": 1, "state_id": "u-qa", "title": "UI in QA"],
            ["id": "i4", "team_id": "api", "number": 1, "state_id": "a-todo", "title": "API work"],
            ["id": "i5", "team_id": "ops", "number": 1, "state_id": "o-todo", "title": "Ops work"],
            ["id": "i6", "team_id": "ui", "number": 2, "state_id": "u-todo", "title": "UI triage-free"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func parentViewsRollUpEverySubTeamsIssues() throws {
    let ws = try fixture()
    // ENG's Issues view shows its own and every sub-team's issues, at any depth; not OPS's.
    let eng = Set(ws.issues(matching: IssueFilter(teamId: "eng")).map(\.id))
    #expect(eng == ["i1", "i2", "i3", "i4", "i6"])
    // WEB rolls up UI; a leaf shows itself.
    #expect(Set(ws.issues(matching: IssueFilter(teamId: "web")).map(\.id)) == ["i2", "i3", "i6"])
    #expect(Set(ws.issues(matching: IssueFilter(teamId: "ui")).map(\.id)) == ["i3", "i6"])
    // Grouped by status: same-named statuses merge (ENG's and WEB's In Progress are one group),
    // and sub-team statuses ENG lacks (QA, "To do") still get their group.
    let groups = ws.sections(IssueFilter(teamId: "eng"), display: DisplayOptions())
    let byTitle = Dictionary(uniqueKeysWithValues: groups.map { ($0.title, Set($0.issues.map(\.id))) })
    #expect(byTitle["In Progress"] == ["i1", "i2"])
    #expect(byTitle["QA"] == ["i3"])
    #expect(byTitle["To do"] == ["i4"])
    #expect(byTitle["Todo"] == ["i6"])
    #expect(groups.flatMap(\.issues).count == 5)
    let legacy = ws.groupedByState(IssueFilter(teamId: "eng"))
    #expect(legacy.flatMap(\.issues).count == 5)
    #expect(Set(legacy.first { $0.state.name == "In Progress" }?.issues.map(\.id) ?? []) == ["i1", "i2"])
    // A custom view's "Team is Engineering" covers the sub-teams too; "Team is Web" does not reach ENG.
    var view = ViewFilter(conditions: [FilterCondition(.team, .in, ["eng"])])
    let viewed = ws.sections(IssueFilter(), view: view, display: DisplayOptions()).flatMap(\.issues).map(\.id)
    #expect(Set(viewed) == ["i1", "i2", "i3", "i4", "i6"])
    view = ViewFilter(conditions: [FilterCondition(.team, .in, ["web"])])
    #expect(Set(ws.sections(IssueFilter(), view: view, display: DisplayOptions()).flatMap(\.issues).map(\.id)) == ["i2", "i3", "i6"])
}

@MainActor @Test func sidebarNestsSubTeamsUnderTheirParents() throws {
    let ws = try fixture()
    let rows = SubTeams.sidebarRows(ws).map { "\(String(repeating: "  ", count: $0.depth))\($0.team.key)" }
    // Ada is in ENG, WEB, UI, API and SEC (not RED or BLUE).
    #expect(rows == ["ENG", "  API", "  WEB", "    UI", "SEC"])
    #expect(ws.teamPath("ui") == "Engineering › Web › Interface")
    #expect(ws.teamAncestors("ui") == ["web", "eng"])
    #expect(ws.teamAndSubTeams("eng") == ["eng", "web", "api", "ui"])
    #expect(ws.teamHeight("eng") == 3)
    // Wes is in ENG and WEB only: WEB nests under ENG; a sub-team whose parent I'm not in starts at the top.
    let wes = try fixture(me: "wes")
    #expect(SubTeams.sidebarRows(wes).map { "\($0.depth)\($0.team.key)" } == ["0ENG", "1WEB"])
    let tree = SubTeams.tree([ws.teams["ui"]!, ws.teams["api"]!], in: ws).map { "\($0.depth)\($0.team.key)" }
    #expect(tree == ["0API", "0UI"])
}

@MainActor @Test func nestingIsLimitedToFiveLevelsWithoutLoopsAndOnlyForOwners() throws {
    let ws = try fixture()
    // Loops.
    #expect(SubTeams.refusal(ws, team: "eng", parent: "ui")?.contains("sub-teams") == true)
    #expect(SubTeams.refusal(ws, team: "eng", parent: "eng") != nil)
    // Depth: ENG (3 levels) under OPS is 4: fine for depth, but Ada doesn't own OPS.
    #expect(SubTeams.refusal(ws, team: "eng", parent: "ops")?.contains("owners of Ops") == true)
    // A chain of five, then a sixth.
    let deep = try fixture()
    deep.replaceAll(entities: [
        "users": [["id": "ada", "name": "Ada", "role": "admin", "active": true, "kind": "person"]],
        "teams": [["id": "a", "key": "A", "name": "A"], ["id": "b", "key": "B", "name": "B", "parent_team_id": "a"],
                  ["id": "c", "key": "C", "name": "C", "parent_team_id": "b"], ["id": "d", "key": "D", "name": "D", "parent_team_id": "c"],
                  ["id": "e", "key": "E", "name": "E", "parent_team_id": "d"], ["id": "f", "key": "F", "name": "F"]],
    ], seq: 2)
    #expect(SubTeams.refusal(deep, team: "f", parent: "e")?.contains("5 levels") == true)
    #expect(SubTeams.refusal(deep, team: "f", parent: "d") == nil)
    #expect(!SubTeams.parentCandidates(deep, for: "f").map(\.id).contains("e"))
    #expect(!SubTeams.parentCandidates(deep, for: "b").map(\.id).contains("c"), "its own sub-teams are not offered")
    // Re-parenting is for owners and admins (MEM-09): Wes owns WEB, not ENG.
    let wes = try fixture(me: "wes")
    #expect(SubTeams.mayReparent(wes, team: wes.teams["web"]!))
    #expect(!SubTeams.mayReparent(wes, team: wes.teams["eng"]!))
}

@MainActor @Test func nestPreviewReportsStatusAndLabelClashesAndPlanEncodes() throws {
    let ws = try fixture()
    // Nesting UI (under WEB already) elsewhere: under API, inheriting its workflow.
    let p = ws.nestPreview(team: "ui", parent: "api", inheritWorkflow: true)
    #expect(p.refusal == nil)
    let row = { (id: String) in p.statuses.first { $0.id == id }! }
    #expect(row("u-qa").defaultTarget == "a-done" || row("u-qa").defaultTarget == "a-todo")
    #expect(row("u-qa").clash)
    #expect(row("u-done").defaultTarget == "a-done" && !row("u-done").clash)
    #expect(row("u-todo").defaultTarget == "a-todo" && row("u-todo").clash, "Todo vs To do: same category, other name")
    #expect(row("u-qa").issues == 1)
    // Labels: UI's "bug" clashes with ENG's "Bug" (ENG is above API).
    #expect(p.labels.map(\.id) == ["l-ui-bug"])
    #expect(p.labels.first?.parentLabel == "l-bug")
    // Nesting under ENG directly: same clash; WEB's members are all in ENG already.
    #expect(ws.nestPreview(team: "web", parent: "eng", inheritWorkflow: false).joining.isEmpty)
    #expect(ws.nestPreview(team: "ops", parent: "eng", inheritWorkflow: false).joining == ["ola"])
    let plan = NestPlan(statuses: ["u-qa": "a-todo"], labels: ["l-ui-bug": .rename("UI bug"), "l-pixel": .merge])
    let json = plan.json
    #expect(json.object?["statuses"]?.object?["u-qa"]?.string == "a-todo")
    #expect(json.object?["labels"]?.object?["l-ui-bug"]?.object?["rename"]?.string == "UI bug")
    #expect(json.object?["labels"]?.object?["l-pixel"]?.object?["merge"]?.bool == true)
}

@MainActor @Test func subTeamsUseParentLabelsAndTemplates() throws {
    let ws = try fixture()
    // UI's label picker offers ENG's Bug (two levels up), workspace labels and its own; not OPS's.
    let ui = Set(ws.applicableLabels(teams: ["ui"]).map(\.id))
    #expect(ui.isSuperset(of: ["l-bug", "l-pixel", "l-all"]))
    #expect(!ui.contains("l-ops"))
    // ENG does not get its sub-teams' labels.
    #expect(!ws.applicableLabels(teams: ["eng"]).map(\.id).contains("l-pixel"))
    // Issues of WEB and API together share ENG's labels.
    #expect(ws.applicableLabels(teams: ["web", "api"]).map(\.id).contains("l-bug"))
    // Templates: ENG's serves UI; OPS's does not.
    #expect(ws.templates(for: "ui").map(\.id).contains("t-eng"))
    #expect(!ws.templates(for: "ui").map(\.id).contains("t-ops"))
    #expect(ws.template(named: "Bug report", team: "ui")?.id == "t-eng")
    // ENG's template presets ENG's In Progress: in WEB (which mirrors ENG) it lands on WEB's mirror.
    #expect(ws.presetState("e-prog", team: "web") == "w-prog")
    #expect(ws.presetState("e-prog", team: "api") == nil, "API has its own workflow")
    // Picking ENG's template in a WEB composer keeps WEB and lands on WEB's mirror status.
    let f = ws.apply(ws.templates["t-eng"]!, to: IssueFields(teamId: "web"))
    #expect(f.teamId == "web" && f.stateId == "w-prog")
    #expect(ws.apply(ws.templates["t-ops"]!, to: IssueFields(teamId: "web")).teamId == "ops", "another team's template still moves the composer")
}

@MainActor @Test func restrictedSubTeamsOfAPrivateParentAreJoinableByParentMembers() throws {
    let ws = try fixture()
    let red = ws.teams["red"]!, blue = ws.teams["blue"]!
    #expect(SubTeams.isDiscoverable(ws, team: red))
    #expect(TeamRules.mayJoin(ws, team: red))
    var inviteOnly = red
    inviteOnly.joinPolicy = "invite"
    #expect(SubTeams.isDiscoverable(ws, team: inviteOnly))
    #expect(!TeamRules.mayJoin(ws, team: inviteOnly))
    #expect(SubTeams.isRestricted(ws, team: red))
    #expect(!SubTeams.isRestricted(ws, team: blue))
    #expect(!SubTeams.isDiscoverable(ws, team: blue))
    #expect(!TeamRules.mayJoin(ws, team: blue))
    // Wes is not in SEC: neither.
    let wes = try fixture(me: "wes")
    #expect(!SubTeams.isDiscoverable(wes, team: wes.teams["red"]!))
}
