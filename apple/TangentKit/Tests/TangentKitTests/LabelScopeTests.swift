import Foundation
import Testing
@testable import TangentKit

/// ENG (Ada owns it; it keeps its labels with owners) has the sub-team WEB, which Wes owns and
/// UI sits below. ENG has Bug and a single-pick group Area; WEB has Pixel; the workspace has Docs.
/// ENG's triage rule adds Docs to bugs, and its SLA covers Area/iOS.
@MainActor
private func scopeFixture(me: String = "wes") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [
            ["id": "ada", "name": "Ada", "role": "member", "active": true, "kind": "person"],
            ["id": "wes", "name": "Wes", "role": "member", "active": true, "kind": "person"],
        ],
        "teams": [
            ["id": "eng", "key": "ENG", "name": "Engineering", "label_management": "owners"],
            ["id": "web", "key": "WEB", "name": "Web", "parent_team_id": "eng"],
            ["id": "ui", "key": "UI", "name": "Interface", "parent_team_id": "web"],
        ],
        "team_members": [
            ["id": "m1", "team_id": "eng", "user_id": "ada", "role": "owner"],
            ["id": "m2", "team_id": "eng", "user_id": "wes", "role": "member"],
            ["id": "m3", "team_id": "web", "user_id": "wes", "role": "owner"],
        ],
        "labels": [
            ["id": "docs", "team_id": nil, "name": "Docs", "color": "#8A8F98", "is_group": false, "exclusive": false],
            ["id": "bug", "team_id": "eng", "name": "Bug", "color": "#EB5757", "description": "Something broke", "is_group": false, "exclusive": false],
            ["id": "area", "team_id": "eng", "name": "Area", "color": "#4CB782", "is_group": true, "exclusive": true],
            ["id": "ios", "team_id": "eng", "name": "iOS", "parent_id": "area", "color": "#4CB782", "is_group": false, "exclusive": false],
            ["id": "crash", "team_id": "eng", "name": "Crash", "color": "#EB5757", "is_group": false, "exclusive": false],
            ["id": "pixel", "team_id": "web", "name": "Pixel", "color": "#26B5CE", "is_group": false, "exclusive": false],
            ["id": "deep", "team_id": "ui", "name": "Deep", "color": "#26B5CE", "is_group": false, "exclusive": false],
        ],
        "issues": [
            ["id": "w1", "team_id": "web", "number": 1, "title": "Login", "state_id": "s", "label_ids": ["bug"]],
            ["id": "e1", "team_id": "eng", "number": 1, "title": "Crash", "state_id": "s", "label_ids": []],
        ],
        "rules": [
            ["id": "r1", "team_id": "eng", "kind": "triage", "name": "Route bugs", "position": 1, "enabled": true,
             "filters": ["match": "all", "conditions": [["field": "label", "op": "in", "values": ["bug"]]]],
             "actions": ["label_ids": ["docs"]]],
            ["id": "r2", "team_id": "eng", "kind": "sla", "name": "Mobile fixes", "position": 2, "enabled": true,
             "filters": ["match": "all", "conditions": [], "groups": [["match": "any", "conditions": [["field": "label", "op": "in", "values": ["ios"]]]]]],
             "actions": ["sla": ["value": 2, "unit": "days"]]],
        ],
    ], seq: 1)
    return ws
}

/// PROP-08: a sub-team's labels page lists its own labels and, read-only, those it inherits
/// from every team above (nearest first). Inherited ones are edited at their own team, and only
/// by whoever that team lets edit labels.
@MainActor
@Test func aSubTeamListsInheritedLabelsThatOnlyTheParentEdits() throws {
    let ws = try scopeFixture()
    let web = ws.teamLabelList("web")
    #expect(web.own.map(\.id) == ["pixel"])
    #expect(web.inherited.map(\.teamId) == ["eng"])
    #expect(web.inherited[0].labels.map(\.id) == ["area", "ios", "bug", "crash"], "groups list their labels beneath them")
    let ui = ws.teamLabelList("ui")
    #expect(ui.own.map(\.id) == ["deep"])
    #expect(ui.inherited.map(\.teamId) == ["web", "eng"], "nearest team first")
    #expect(ws.teamLabelList("eng").inherited.isEmpty)
    // Wes owns WEB: he edits WEB's labels there, but not ENG's, neither from WEB nor at ENG.
    #expect(ws.mayEditLabel("pixel", from: "web"))
    #expect(!ws.mayEditLabel("bug", from: "web"), "an inherited label is edited at its own team")
    #expect(!ws.mayEditLabel("bug", from: "eng"), "ENG keeps its labels with owners")
    #expect(!ws.mayEditLabel("bug", from: nil))
    // Ada owns ENG: she edits Bug at ENG (and on the workspace page), still not from WEB.
    let ada = try scopeFixture(me: "ada")
    #expect(ada.mayEditLabel("bug", from: "eng") && ada.mayEditLabel("bug", from: nil))
    #expect(!ada.mayEditLabel("bug", from: "web"))
    #expect(ada.labelUsers("bug") == ["web", "ui"], "the sub-teams that inherit it")
}

/// PROP-10: the picker also takes "Group:Name"; a group the picker makes is single-pick,
/// as a group made under Settings › Labels is.
@MainActor
@Test func pickerTakesAColonTooAndItsNewGroupsAreSinglePick() throws {
    #expect(LabelInput.parse("Type:Bug") == LabelInput(group: "Type", name: "Bug"))
    #expect(LabelInput.parse(" Type : Bug fix ") == LabelInput(group: "Type", name: "Bug fix"))
    #expect(LabelInput.parse("Type/Bug: later") == LabelInput(group: "Type", name: "Bug: later"), "the first separator splits")
    #expect(LabelInput.parse("Type:") == nil)
    #expect(LabelInput.parse("Type:a/b") == nil)
    let ws = try scopeFixture()
    _ = try #require(ws.createLabelFromPicker("Kind:Chore", teamId: "web", applyTo: ["w1"]))
    let out = ws.store.outbox()
    #expect(out[0].data["is_group"] == .bool(true) && out[0].data["name"] == .string("Kind") && out[0].data["exclusive"] == .bool(true))
    #expect(out[1].data["name"] == .string("Chore"))
    // Inside an existing group, nothing new is made single-pick.
    _ = try #require(ws.createLabelFromPicker("Area/Android", teamId: "eng", applyTo: []))
    #expect(ws.store.outbox().count == 4 && ws.store.outbox()[3].data["exclusive"] == .bool(false))
}

/// PROP-11: the Rules column counts the triage and SLA rules a label is used in, beside saved
/// views and intake addresses.
@MainActor
@Test func labelRulesIncludeTriageAndSLARules() throws {
    let ws = try scopeFixture()
    #expect(ws.labelReferences("bug") == ["Triage rule: Route bugs"])
    #expect(ws.labelReferences("docs") == ["Triage rule: Route bugs"], "a rule that adds the label uses it too")
    #expect(ws.labelReferences("ios") == ["SLA: Mobile fixes"], "nested filter groups count")
    #expect(ws.labelReferences("area") == ["SLA: Mobile fixes"], "a group is used where its labels are")
    #expect(ws.labelReferences("pixel").isEmpty)
}

/// PROP-12: every bulk action of the settings page is one batch, so a refused request applies
/// none of it when the outbox retries.
@MainActor
@Test func everyBulkLabelActionTravelsAsOneBatch() async throws {
    func oneBatch(_ act: (Workspace) -> Void) throws -> Bool {
        let ws = try scopeFixture(me: "ada")
        act(ws)
        let out = ws.store.outbox()
        return out.count > 1 && Set(out.map(\.batch)).count == 1 && out[0].batch != nil
    }
    #expect(try oneBatch { $0.moveLabels(["bug", "pixel"], toTeam: nil) })
    #expect(try oneBatch { $0.mergeLabels(["pixel", "deep"], into: "bug") })
    #expect(try oneBatch { $0.setLabelsArchived(["bug", "pixel"], true) })
    #expect(try oneBatch { $0.deleteLabels(["bug", "pixel"]) })
    #expect(try oneBatch { $0.setLabelsParent(["bug", "crash"], "area") })
    // A refused grouping applies nothing on the retry.
    let ws = try scopeFixture(me: "ada")
    let extra = Mutation(entity: "labels", id: "x", kind: "create", data: ["name": .string("X"), "team_id": .string("eng")])
    ws.submit([extra])
    ws.setLabelsParent(["bug", "x"], "area")
    var applied: [String] = []
    let r = await SyncEngine.redeliver(ws.store.outbox()) { muts in
        if muts.contains(where: { $0.id == "x" && $0.data["parent_id"] != nil }) { throw SyncEngine.SyncError.rejected("Area holds at most 250 labels") }
        applied += muts.map { "\($0.entity)/\($0.id)/\($0.kind)" }
    }
    #expect(applied == ["labels/x/create"])
    #expect(r.errors == ["Area holds at most 250 labels"])
}

/// PROP-12 (wave 26 fix): issues of a team's sub-teams don't stop a label moving into that team,
/// since sub-teams use the labels of every team above; issues of a team above or beside still do.
@MainActor
@Test func subTeamIssuesDontBlockMovingALabelIntoTheTeamAbove() throws {
    let ws = try scopeFixture()
    func issue(_ seq: Int, _ id: String, _ team: String, _ labels: [String]) -> Op {
        Op(seq: seq, entity: "issues", id: id, kind: "update",
           data: ["id": .string(id), "team_id": .string(team), "number": .number(Double(seq)), "title": "x", "state_id": "s", "label_ids": .array(labels.map(JSON.string))])
    }
    // Docs (a workspace label) is used only in WEB and UI, both under ENG.
    ws.apply(ops: [issue(2, "w1", "web", ["docs"]), issue(3, "u1", "ui", ["docs"])])
    #expect(ws.moveProblem(["docs"], toTeam: "eng") == nil, "WEB and UI are below ENG")
    #expect(ws.moveProblem(["docs"], toTeam: "web") == nil, "UI is below WEB")
    #expect(ws.moveProblem(["docs"], toTeam: "ui") == "1 issue in other teams use this label", "WEB is above UI")
    // An ENG issue keeps it out of WEB, but not out of ENG.
    ws.apply(ops: [issue(4, "e1", "eng", ["docs"])])
    #expect(ws.moveProblem(["docs"], toTeam: "web") == "1 issue in other teams use this label")
    #expect(ws.moveProblem(["docs"], toTeam: "eng") == nil)
}

/// Wave 26 fix: grouping checks the 250-label limit and scope in the kit, so every caller (the
/// bulk Group action, the row menu, the `label group` automation verb) is refused alike and
/// sends nothing.
@MainActor
@Test func groupingIntoAFullGroupIsRefusedForEveryCaller() throws {
    let ws = try scopeFixture(me: "ada")
    // Fill Area (iOS is already in it) up to 249, then add two free ENG labels.
    var ops: [Op] = []
    for n in 0..<(Workspace.labelGroupLimit - 2) {
        ops.append(Op(seq: 2 + n, entity: "labels", id: "a\(n)", kind: "update",
                      data: ["id": .string("a\(n)"), "team_id": "eng", "name": .string("A\(n)"), "parent_id": "area", "color": "#4CB782", "is_group": false, "exclusive": false]))
    }
    ws.apply(ops: ops)
    #expect(ws.labels(inGroup: "area").count == Workspace.labelGroupLimit - 1)
    #expect(ws.setLabelsParent(["bug", "crash"], "area") == "Area can hold at most 250 labels.")
    #expect(ws.store.outbox().isEmpty, "nothing sent")
    #expect(ws.setLabelsParent(["pixel"], "area") == "Labels join groups of their own scope; move them first.")
    #expect(ws.store.outbox().isEmpty)
    #expect(ws.setLabelsParent(["bug", "ios"], "area") == nil, "iOS is already in it: one more fits")
    #expect(ws.store.outbox().map(\.id) == ["bug"])
}
