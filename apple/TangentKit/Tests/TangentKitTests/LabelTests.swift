import Foundation
import Testing
@testable import TangentKit

/// Two teams (ENG, APP), a workspace label, a team "Bug" in each, an exclusive "Size" group
/// and a multi-pick "Area" group, as the server's bootstrap sends them.
@MainActor
private func labelFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering", "issue_seq": 3], ["id": "app", "key": "APP", "name": "Apps", "issue_seq": 2]],
        "workflow_states": [
            ["id": "s-eng", "team_id": "eng", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "s-app", "team_id": "app", "name": "Todo", "type": "unstarted", "position": 1],
        ],
        "labels": [
            ["id": "docs", "team_id": nil, "name": "Docs", "color": "#8A8F98", "description": "Writing and guides", "is_group": false, "exclusive": false],
            ["id": "bug-eng", "team_id": "eng", "name": "Bug", "color": "#EB5757", "is_group": false, "exclusive": false],
            ["id": "bug-app", "team_id": "app", "name": "bug", "color": "#EB5757", "is_group": false, "exclusive": false],
            ["id": "size", "team_id": nil, "name": "Size", "color": "#5E6AD2", "is_group": true, "exclusive": true],
            ["id": "s", "team_id": nil, "name": "S", "parent_id": "size", "color": "#5E6AD2", "is_group": false, "exclusive": false],
            ["id": "l", "team_id": nil, "name": "L", "parent_id": "size", "color": "#5E6AD2", "is_group": false, "exclusive": false],
            ["id": "area", "team_id": nil, "name": "Area", "color": "#4CB782", "is_group": true, "exclusive": false],
            ["id": "ios", "team_id": nil, "name": "iOS", "parent_id": "area", "color": "#4CB782", "is_group": false, "exclusive": false],
            ["id": "old", "team_id": nil, "name": "Legacy", "color": "#8A8F98", "is_group": false, "exclusive": false, "archived_at": "2026-12-01T00:00:00.000Z"],
        ],
        "issues": [
            ["id": "e1", "team_id": "eng", "number": 1, "title": "Crash on launch", "state_id": "s-eng", "label_ids": ["bug-eng", "s"]],
            ["id": "e2", "team_id": "eng", "number": 2, "title": "Write the guide", "state_id": "s-eng", "label_ids": ["docs", "old"]],
            ["id": "a1", "team_id": "app", "number": 1, "title": "Button misaligned", "state_id": "s-app", "label_ids": ["bug-app"]],
            ["id": "a2", "team_id": "app", "number": 2, "title": "Widget", "state_id": "s-app", "label_ids": []],
        ],
        "views": [
            ["id": "v1", "name": "Bugs", "shared": true, "owner_id": "u1", "filters": ["match": "all", "conditions": [], "groups": [
                ["match": "any", "conditions": [["field": "label", "op": "in", "values": ["bug-eng"]]]],
            ]], "display": [:]],
        ],
    ], seq: 1)
    return ws
}

@MainActor
@Test func pickerTextParsesGroupAndName() {
    #expect(LabelInput.parse("Bug") == LabelInput(name: "Bug"))
    #expect(LabelInput.parse("  Area / Network  stack ") == LabelInput(group: "Area", name: "Network stack"))
    #expect(LabelInput.parse("/Network") == LabelInput(name: "Network"))
    #expect(LabelInput.parse("Area/") == nil)
    #expect(LabelInput.parse("   ") == nil)
    #expect(LabelInput.parse("a/b/c") == nil)
    #expect(Workspace.labelNameProblem("Priority") != nil)
    #expect(Workspace.labelNameProblem("due   date") != nil)
    #expect(Workspace.labelNameProblem("Priority work") == nil)
}

@MainActor
@Test func pickerTextResolvesToExistingOrNewLabels() throws {
    let ws = try labelFixture()
    // Existing labels, matched ignoring case, in the issue's team's scope.
    #expect(ws.labelPick("bug", teamId: "eng") == .existing("bug-eng"))
    #expect(ws.labelPick("BUG", teamId: "app") == .existing("bug-app"))
    #expect(ws.labelPick("area/IOS", teamId: "eng") == .existing("ios"))
    // A name already used in a group must be typed with it.
    if case .invalid(let why) = ws.labelPick("iOS", teamId: "eng") { #expect(why.contains("Area/iOS")) } else { Issue.record("expected invalid") }
    // New label, new label in an existing group, new label in a new group.
    #expect(ws.labelPick("Regression", teamId: "eng") == .create(name: "Regression", groupId: nil, newGroup: nil, teamId: "eng"))
    // Inside an existing workspace group, the new label is the workspace's too.
    #expect(ws.labelPick("area/Android", teamId: "eng") == .create(name: "Android", groupId: "area", newGroup: nil, teamId: nil))
    #expect(ws.labelPick("Platform/Web", teamId: nil) == .create(name: "Web", groupId: nil, newGroup: "Platform", teamId: nil))
    // Reserved and archived names.
    if case .invalid = ws.labelPick("Estimate", teamId: "eng") {} else { Issue.record("reserved") }
    if case .invalid = ws.labelPick("Status/Thing", teamId: "eng") {} else { Issue.record("reserved group") }
    if case .invalid(let why) = ws.labelPick("legacy", teamId: "eng") { #expect(why.contains("archived")) } else { Issue.record("archived") }
}

@MainActor
@Test func creatingFromThePickerSendsGroupLabelAndIssueInOneBatchInOrder() throws {
    let ws = try labelFixture()
    let id = try #require(ws.createLabelFromPicker("Platform/Web", teamId: "app", applyTo: ["a1", "a2"]))
    let out = ws.store.outbox()
    #expect(out.map(\.entity) == ["labels", "labels", "issues", "issues"])
    #expect(out[0].data["is_group"] == .bool(true) && out[0].data["name"] == .string("Platform") && out[0].data["team_id"] == .string("app"))
    #expect(out[1].id == id && out[1].data["parent_id"] == .string(out[0].id))
    #expect(ws.labels[id]?.parentId == out[0].id)
    #expect(ws.issues["a1"]?.labelIds == ["bug-app", id])
    #expect(ws.issues["a2"]?.labelIds == [id])
    // An existing label is applied, not created again.
    #expect(ws.createLabelFromPicker("platform/web", teamId: "app", applyTo: ["a2"]) == id)
    #expect(ws.store.outbox().count == 5)
}

@MainActor
@Test func singlePickGroupsReplaceTheirOtherLabel() throws {
    let ws = try labelFixture()
    #expect(ws.labelsAfterToggle(["bug-eng", "s"], "l") == ["bug-eng", "l"])
    #expect(ws.labelsAfterToggle(["ios"], "docs") == ["ios", "docs"])
    #expect(ws.labelsAfterToggle(["s", "docs"], "s") == ["docs"])
    ws.toggleLabel(["e1"], "l")
    #expect(ws.issues["e1"]?.labelIds == ["bug-eng", "l"])
}

@MainActor
@Test func sameNamedTeamLabelsBehaveAsOne() throws {
    let ws = try labelFixture()
    #expect(ws.sameLabel("bug-eng", "bug-app"))
    #expect(!ws.sameLabel("bug-eng", "docs"))
    #expect(ws.equivalentLabel("bug-eng", team: "app") == "bug-app")
    #expect(ws.equivalentLabel("docs", team: "app") == "docs")
    #expect(ws.equivalentLabel("bug-eng", team: "nope") == nil)
    // Filters: either team's Bug finds both teams' issues.
    let f = ViewFilter(conditions: [FilterCondition(.label, .in, ["bug-app"])])
    #expect(ws.issues.values.filter { f.matches($0, in: ws) }.map(\.id).sorted() == ["a1", "e1"])
    let none = ViewFilter(conditions: [FilterCondition(.label, .notIn, ["bug-eng"])])
    #expect(ws.issues.values.filter { none.matches($0, in: ws) }.map(\.id).sorted() == ["a2", "e2"])
    // Search by label name finds both.
    #expect(Set(ws.search("bug").map(\.id)) == ["a1", "e1"])
    // Grouping by label: one "Bug" section across teams.
    let sections = ws.sections(IssueFilter(), view: ViewFilter(), display: DisplayOptions(grouping: .label))
    let bug = try #require(sections.first { $0.title.lowercased() == "bug" })
    #expect(Set(bug.issues.map(\.id)) == ["a1", "e1"])
    #expect(sections.filter { $0.title.lowercased() == "bug" }.count == 1)
    // Applying one team's Bug to issues of both teams gives each its own team's label.
    ws.applyLabel(["a2", "e2"], "bug-eng")
    #expect(ws.issues["a2"]?.labelIds == ["bug-app"])
    #expect(ws.issues["e2"]?.labelIds == ["docs", "old", "bug-eng"])
    // The multi-team picker lists Bug once.
    let names = ws.pickerLabels(for: ["a1", "e1"]).map(\.name).map { $0.lowercased() }
    #expect(names.filter { $0 == "bug" }.count == 1)
    #expect(!names.contains("legacy"), "archived labels are not offered")
    // And the pair is offered for promotion to one workspace label.
    #expect(ws.promotableLabels.count == 1 && Set(ws.promotableLabels[0]) == ["bug-eng", "bug-app"])
}

@MainActor
@Test func promotingSendsOneMoveAndMergesInOneBatch() throws {
    let ws = try labelFixture()
    ws.promoteLabels(["bug-eng", "bug-app"])
    let out = ws.store.outbox()
    #expect(out.count == 2)
    #expect(out[0].id == "bug-eng" && out[0].data["team_id"] == .null)
    #expect(out[1].id == "bug-app" && out[1].data["merge_into"] == .string("bug-eng"))
}

@MainActor
@Test func labelPagesUsageReferencesAndHover() throws {
    let ws = try labelFixture()
    #expect(Set(ws.issueIds(withLabel: "bug-eng")) == ["e1", "a1"])
    #expect(ws.issueIds(withLabel: "bug-eng", acrossTeams: false) == ["e1"])
    #expect(Set(ws.issueIds(withLabel: "size")) == ["e1"], "a group's page lists its labels' issues")
    #expect(ws.labelIssueCounts["bug-eng"] == 1 && ws.labelIssueCounts["docs"] == 1)
    let intake = [InboundToken(id: "t1", teamId: "eng", label: "Support form", template: InboundPresets(labels: ["docs"]))]
    #expect(ws.labelReferences("bug-eng", intake: intake) == ["View: Bugs"])
    #expect(ws.labelReferences("bug-app", intake: intake) == ["View: Bugs"], "the view filters both teams' Bug as one")
    #expect(ws.labelReferences("docs", intake: intake) == ["Intake: Support form"])
    #expect(ws.labelTooltip("docs") == "Docs — Writing and guides")
    #expect(ws.labelTooltip("s") == "Size/S")
    #expect(ws.labelTooltip("old") == "Legacy — Archived")
    // Moves into a team are refused while another team uses the label.
    #expect(ws.moveProblem(["docs"], toTeam: "app") != nil)
    #expect(ws.moveProblem(["docs"], toTeam: "eng") == nil)
    #expect(ws.moveProblem(["docs"], toTeam: nil) == nil)
}

@MainActor
@Test func labelRowsDecodeGroupsDescriptionsAndArchive() throws {
    let ws = try labelFixture()
    let size = try #require(ws.labels["size"])
    #expect(size.isGroup && size.exclusive)
    #expect(ws.labels["s"]?.parentId == "size")
    #expect(ws.labels["old"]?.isArchived == true)
    #expect(ws.labels["docs"]?.description == "Writing and guides")
    #expect(ws.labelGroups.map(\.id) == ["area", "size"])
    #expect(ws.labels(inGroup: "size").map(\.id) == ["l", "s"])
    #expect(!ws.applicableLabels(teams: ["eng"]).contains { $0.id == "old" || $0.isGroup || $0.id == "bug-app" })
}

/// PROP-10: the server applies one `/api/mutate` request in one transaction. When a batch is
/// refused, the second try must keep a picker's group, label and issue writes together, so a
/// refused label never leaves its new group (or half its issues) behind.
@MainActor
@Test func aRefusedPickerBatchAppliesNothingOnTheRetry() async throws {
    let ws = try labelFixture()
    let other = Mutation(entity: "issues", id: "e2", kind: "update", data: ["title": .string("Write the docs")])
    ws.submit([other])
    _ = try #require(ws.createLabelFromPicker("Platform/Web", teamId: "app", applyTo: ["a1", "a2"]))
    let outbox = ws.store.outbox()
    #expect(outbox.count == 5)
    // A transactional fake server that refuses any request holding the new "Web" label.
    var applied: [String] = []
    let r = await SyncEngine.redeliver(outbox) { muts in
        if muts.contains(where: { $0.entity == "labels" && $0.data["name"] == .string("Web") }) {
            throw SyncEngine.SyncError.rejected("a label named Web already exists")
        }
        applied += muts.map { "\($0.entity)/\($0.id)" }
    }
    // The unrelated edit went through; nothing of the picker's batch did.
    #expect(applied == ["issues/e2"])
    #expect(r.errors == ["a label named Web already exists"])
    #expect(Set(r.settled) == Set(outbox.map(\.mutation_id)) && !r.offline)
    // The picker's writes travel as one group; a single write needs none.
    let groups = Set(outbox.dropFirst().map(\.batch))
    #expect(groups.count == 1 && groups.first! != nil && outbox[0].batch == nil)
}

@Test func outboxRequestsNeverCutABatchInTwo() {
    func m(_ batch: String?) -> Mutation { var x = Mutation(entity: "issues", id: "i", kind: "update"); x.batch = batch; return x }
    let out = [m(nil), m("a"), m("a"), m("a"), m(nil)]
    // A cut inside a batch moves back to its start...
    #expect(SyncEngine.nextBatch(out, limit: 2).count == 1)
    // ...or, when the batch is at the front, takes it whole.
    #expect(SyncEngine.nextBatch(Array(out.dropFirst()), limit: 2).count == 3)
    #expect(SyncEngine.nextBatch(out, limit: 4).count == 4)
    #expect(SyncEngine.nextBatch(out, limit: 9).count == 5)
    #expect(SyncEngine.groups(out).map(\.count) == [1, 3, 1])
}

/// PROP-10: a refused name keeps the prompt open with what was typed and why; a good one
/// creates the label, applies it and closes the prompt.
@MainActor
@Test func aRefusedNewLabelKeepsTheTypedTextAndSaysWhy() throws {
    let ws = try labelFixture()
    var prompt = LabelPrompt()
    prompt.open("a2")
    prompt.text = "Platform/Docs"
    // Names are unique in a scope whatever the group: the workspace "Docs" refuses it.
    #expect(prompt.create(in: ws, scope: "app", applyTo: ["a2"]) == nil)
    #expect(prompt.isOpen && prompt.target == "a2" && prompt.text == "Platform/Docs")
    #expect(prompt.problem == "\"Docs\" already exists")
    prompt.text = "Legacy"
    #expect(prompt.create(in: ws, scope: "app", applyTo: ["a2"]) == nil)
    #expect(prompt.isOpen && prompt.text == "Legacy" && prompt.problem == "\"Legacy\" is archived")
    prompt.text = "   "
    #expect(prompt.create(in: ws, scope: nil, applyTo: ["a2"]) == nil)
    #expect(prompt.problem == "type a name for the label" && prompt.isOpen)
    #expect(ws.store.outbox().isEmpty, "nothing is written for a refused name")
    // Fixing the name creates it, applies it and closes the prompt.
    prompt.text = "Docs site"
    let created = prompt.create(in: ws, scope: "app", applyTo: ["a2"])
    let id = try #require(created)
    #expect(ws.issues["a2"]?.labelIds == [id])
    #expect(!prompt.isOpen && prompt.text.isEmpty && prompt.problem == nil)
}
