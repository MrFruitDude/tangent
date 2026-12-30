import Foundation
import Testing
@testable import TangentKit

/// Core lets everyone share views with it; Mobile keeps that to its owners, and I am not one.
@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let empty: JSON = ["match": "all", "conditions": []]
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member"], ["id": "u2", "name": "Ola Berg", "role": "member"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"], ["id": "t2", "key": "MOB", "name": "Mobile", "view_management": "owners"]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1", "role": "member"], ["id": "m2", "team_id": "t2", "user_id": "u1", "role": "member"]],
        "views": [
            ["id": "bugs", "name": "Bugs", "description": "Crashes first", "team_id": "t1", "shared": true, "owner_id": "u1", "filters": empty, "display": [:], "kind": "issues", "pinned": true, "sort_order": 1],
            ["id": "all", "name": "Everything", "shared": true, "owner_id": "u2", "filters": empty, "display": [:], "kind": "issues"],
            ["id": "mine", "name": "Scratch", "team_id": "t1", "shared": false, "owner_id": "u1", "filters": empty, "display": [:], "kind": "issues"],
            ["id": "locked", "name": "Mobile plan", "team_id": "t2", "shared": true, "owner_id": "u2", "filters": empty, "display": [:], "kind": "projects"],
            ["id": "road", "name": "Roadmap", "shared": true, "owner_id": "u1", "filters": empty,
             "display": ["layout": "timeline", "latestUpdate": "in:P7D", "sharedBeforePin": true], "kind": "projects"],
            ["id": "goals", "name": "Goals", "shared": true, "owner_id": "u1", "filters": empty, "display": [:], "kind": "initiatives"],
        ],
    ], seq: 1)
    return ws
}

@MainActor
@Test func aNewViewIsPersonalInTheWorkspaceAndSavedToItsTeamWhenThatIsAllowed() throws {
    let ws = try fixture()
    #expect(ws.newViewDraft(team: nil).place == .personal)
    #expect(ws.newViewDraft(team: "t1").place == .team("t1"))
    // Mobile's owners keep its shared views: mine starts personal, and still lists Mobile's work.
    let mobile = ws.newViewDraft(kind: .projects, team: "t2")
    #expect(mobile.place == .personal && mobile.scopeTeamId == "t2" && !mobile.shared)
    #expect(ws.viewTeams.map(\.id) == ["t1"])
}

@MainActor
@Test func saveToDecidesWhoSeesTheViewAndWhatItLists() throws {
    let ws = try fixture()
    var d = ws.newViewDraft(team: "t1")
    d.issueFilter = ViewFilter(conditions: [FilterCondition(.priority, .in, ["1"])])
    d.issueDisplay.layout = .board
    #expect(d.savedName == "All issues", "an unnamed view is called what it shows")
    d.name = "  Urgent  "
    d.description = " Look here first "
    d.icon = "flame"
    for (place, team, shared) in [(ViewDraft.Place.personal, "t1", false), (.team("t2"), "t2", true), (.workspace, nil, true)] as [(ViewDraft.Place, String?, Bool)] {
        d.place = place
        #expect(d.scopeTeamId == team)
        let id = ws.createView(from: d)
        let v = try #require(ws.views[id])
        #expect(v.teamId == team && v.shared == shared && v.ownerId == "u1")
        #expect(v.name == "Urgent" && v.description == "Look here first" && v.icon == "flame" && v.kind == .issues && !v.pinned)
        #expect(ViewJSON.decode(ViewFilter.self, v.filtersJSON)?.conditions == d.issueFilter.conditions)
        #expect(ViewJSON.decode(DisplayOptions.self, v.displayJSON)?.layout == .board)
    }
}

@MainActor
@Test func aProjectViewKeepsItsOwnFilterAndDisplay() throws {
    let ws = try fixture()
    var d = ws.newViewDraft(kind: .projects, team: nil)
    #expect(d.savedName == "All projects")
    d.projectFilter = ProjectFilter(conditions: [ProjectCondition(.lead, .in, ["u2"])])
    d.projectDisplay.layout = "timeline"
    d.projectDisplay.properties = ["lead"]
    d.projectDisplay.showEmptyGroups = false
    let id = ws.createView(from: d)
    let v = try #require(ws.views[id])
    #expect(v.kind == .projects)
    #expect(ViewJSON.decode(ProjectFilter.self, v.filtersJSON) == d.projectFilter)
    #expect(ViewJSON.decode(ProjectViewDisplay.self, v.displayJSON) == d.projectDisplay)
}

@MainActor
@Test func editingWritesOnlyWhatChangedAndATabThatLeavesItsPageStopsBeingOne() throws {
    let ws = try fixture()
    var d = ViewDraft(editing: ws.views["bugs"]!)
    #expect(d.place == .team("t1") && d.name == "Bugs" && d.description == "Crashes first")
    let before = ws.pendingCount
    ws.saveDetails(d)
    #expect(ws.pendingCount == before, "nothing changed, nothing sent")
    d.name = ""
    d.description = ""
    ws.saveDetails(d)
    #expect(ws.views["bugs"]!.name == "Bugs" && ws.views["bugs"]!.description == nil && ws.views["bugs"]!.pinned, "an empty name keeps the old one")
    d.place = .personal
    ws.saveDetails(d)
    let v = ws.views["bugs"]!
    #expect(!v.shared && v.teamId == "t1" && !v.pinned)
    // Someone else's shared view: its name may change, its place may not.
    var other = ViewDraft(editing: ws.views["all"]!)
    other.name = "All work"
    other.place = .personal
    ws.saveDetails(other)
    #expect(ws.views["all"]!.name == "All work" && ws.views["all"]!.shared)
    // A view its team keeps with its owners stays as it is.
    var locked = ViewDraft(editing: ws.views["locked"]!)
    locked.name = "Mine now"
    ws.saveDetails(locked)
    #expect(!ws.mayEditView(ws.views["locked"]!) && ws.views["locked"]!.name == "Mobile plan")
}

@MainActor
@Test func savingAProjectViewDropsOptionsTakenBackAndKeepsUnknownOnes() throws {
    let ws = try fixture()
    ws.saveProjectView("road", filter: ProjectFilter(conditions: [ProjectCondition(.priority, .in, ["1"])]), display: ProjectViewDisplay(layout: "board"))
    let o = ws.views["road"]!.display.object!
    #expect(o["layout"] == "board" && o["latestUpdate"] == nil && o["sharedBeforePin"] == true)
    #expect(ViewJSON.decode(ProjectFilter.self, ws.views["road"]!.filtersJSON)?.conditions.count == 1)
}

@MainActor
@Test func theViewsPageListsOneKindAndFindsByNamePlaceOrOwner() throws {
    let ws = try fixture()
    #expect(ws.viewDirectory(team: nil, kind: .issues).map(\.name) == ["Bugs", "Everything", "Scratch"])
    #expect(ws.viewDirectory(team: nil, kind: .projects).map(\.name) == ["Mobile plan", "Roadmap"])
    #expect(ws.viewDirectory(team: "t1", kind: .issues).map(\.name) == ["Bugs", "Scratch"])
    #expect(ws.viewDirectory(team: nil, kind: .issues, matching: "crash").map(\.name) == ["Bugs"])
    #expect(ws.viewDirectory(team: nil, kind: .issues, matching: "ola").map(\.name) == ["Everything"])
    #expect(ws.viewDirectory(team: nil, kind: .issues, matching: "only you").map(\.name) == ["Scratch"])
    #expect(ws.viewDirectory(team: nil, kind: .projects, matching: "mobile").map(\.name) == ["Mobile plan"])
}
