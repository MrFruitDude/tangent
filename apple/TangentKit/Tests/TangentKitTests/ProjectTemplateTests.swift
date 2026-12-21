import Foundation
import Testing
@testable import TangentKit

/// Two teams (I am in TNG), a workspace and a TNG project template, a TNG default, an issue
/// template, an initiative and two page templates.
@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true], ["id": "u2", "name": "Jonas Weber", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 0, "default_project_template_id": "pt-launch"],
                  ["id": "t2", "key": "OPS", "name": "Operations", "issue_seq": 0, "default_project_template_id": "pt-ops-elsewhere"]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"]],
        "initiatives": [["id": "in1", "name": "Grow", "status": "active"]],
        "templates": [["id": "bug", "name": "Bug report", "team_id": "t1", "kind": "standard", "body": "", "sort_order": 1]],
        "project_templates": [
            ["id": "pt-launch", "name": "Feature launch", "team_id": "t1", "sort_order": 1,
             "project": ["name": "Launch: ", "description": "## Goal", "status": "started", "priority": 2, "lead_id": "u2",
                         "member_ids": ["u1", "u2", "gone"], "initiative_ids": ["in1"]],
             "milestones": [["name": "Plan"], ["name": "Ship", "description": "Out"]],
             "issues": [["title": "Plan it", "milestone": "Plan", "children": [["title": "List channels"]]], ["template_id": "bug", "milestone": "Ship"]]],
            ["id": "pt-okr", "name": "Quarterly OKR", "sort_order": 2, "project": ["status": "backlog", "team_ids": ["t2"], "color": "#E5484D"]],
            ["id": "pt-ops", "name": "Ops review", "team_id": "t2", "sort_order": 3],
        ],
        "document_templates": [
            ["id": "dt-notes", "name": "Meeting notes", "title": "Meeting notes", "icon": "📝", "body": "## Agenda", "sort_order": 1],
            ["id": "dt-ops", "name": "Runbook", "team_id": "t2", "body": "## Steps", "sort_order": 2],
        ],
        "documents": [["id": "d1", "title": "Untitled", "body": "", "team_id": "t1", "creator_id": "u1", "sort_order": 1],
                      ["id": "d2", "title": "Written", "body": "Text", "team_id": "t1", "creator_id": "u1", "sort_order": 2]],
    ], seq: 1)
    return ws
}

@Test @MainActor func projectTemplatesDecodeAndAreOfferedPerTeam() throws {
    let ws = try fixture()
    let t = try #require(ws.projectTemplates["pt-launch"])
    #expect(t.milestones.map(\.name) == ["Plan", "Ship"])
    #expect(t.issues.count == 2 && t.issues[0].children.map(\.title) == ["List channels"] && t.issues[1].templateId == "bug")
    #expect(t.issueCount == 3)
    #expect(ws.sortedProjectTemplates.map(\.id) == ["pt-okr", "pt-launch", "pt-ops"], "workspace templates first")
    #expect(ws.projectTemplates(forTeams: ["t1"]).map(\.id) == ["pt-okr", "pt-launch"], "another team's template is not offered")
    #expect(ws.projectTemplates(forTeams: []).count == 3)
    #expect(ws.defaultProjectTemplate(team: "t1")?.id == "pt-launch")
    #expect(ws.defaultProjectTemplate(team: "t2") == nil, "a default that no longer exists is ignored")
}

@Test @MainActor func pickingATemplatePrefillsTheDialogAndSwitchingKeepsWhatWasTyped() throws {
    let ws = try fixture()
    var d = NewProjectDraft(teamIds: ["t1"])
    d = ws.apply(ws.projectTemplates["pt-launch"], to: d)
    #expect(d.name == "Launch: " && d.summary == "## Goal")
    #expect(d.status == .started && d.priority == .high && d.leadId == "u2")
    #expect(d.memberIds == ["u1", "u2"], "a member who is gone is left out")
    #expect(d.initiativeIds == ["in1"] && d.teamIds == ["t1"] && d.templateId == "pt-launch")

    // Typing a name, then switching template: the name stays; the old presets go.
    d.name = "Launch: dark mode"
    d = ws.apply(ws.projectTemplates["pt-okr"], to: d)
    #expect(d.name == "Launch: dark mode")
    #expect(d.summary == "", "the previous template's description was not typed, so it goes")
    #expect(d.status == .backlog && d.leadId == nil && d.memberIds.isEmpty && d.initiativeIds.isEmpty)
    #expect(d.teamIds == ["t1", "t2"], "the page's team stays and the template adds its own")

    // A team picked by hand survives; the template's team goes with "No template".
    d.toggleTeam("t2")
    d.toggleTeam("t2")
    d = ws.apply(nil, to: d)
    #expect(d.templateId == nil && d.teamIds == ["t1", "t2"])
    d.toggleTeam("t2")
    #expect(d.teamIds == ["t1"] && d.pickedTeamIds == ["t1"])
}

@Test @MainActor func creatingFromTheDialogSendsTheTemplateInTheCreate() throws {
    let ws = try fixture()
    var d = ws.apply(ws.projectTemplates["pt-launch"], to: NewProjectDraft(teamIds: ["t1"]))
    d.name = "Launch: search"
    let id = ws.createProject(from: d)
    let p = try #require(ws.projects[id])
    #expect(p.name == "Launch: search" && p.status == .started && p.leadId == "u2" && p.teamIds == ["t1"])
    #expect(ws.template(ofProject: id)?.id == "pt-launch")
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.kind == "create" && sent.entity == "projects")
    #expect(sent.data["template_id"] == .string("pt-launch"))
    #expect(sent.data["member_ids"] == .from(["u1", "u2"]))
}

@Test @MainActor func templatesAreRenamedDuplicatedDeletedAndSetAsDefault() throws {
    let ws = try fixture()
    let copy = try #require(ws.duplicateProjectTemplate("pt-launch"))
    let c = try #require(ws.projectTemplates[copy])
    #expect(c.name == "Feature launch (copy)" && c.teamId == "t1" && c.milestones.count == 2 && c.issues == ws.projectTemplates["pt-launch"]!.issues)
    ws.renameProjectTemplate(copy, "Launch v2")
    #expect(ws.projectTemplates[copy]?.name == "Launch v2")
    ws.setDefaultProjectTemplate(team: "t1", copy)
    #expect(ws.defaultProjectTemplate(team: "t1")?.id == copy)
    ws.deleteProjectTemplate(copy)
    #expect(ws.projectTemplates[copy] == nil)

    let saved = ws.saveProjectTemplate(name: "Empty", teamId: nil, project: ProjectPresets(), milestones: [TemplateMilestone(name: "M1")],
                                       issues: [TemplateIssue(title: "First", milestone: "M1", children: [TemplateChild(title: "Sub")])])
    let row = try #require(ws.store.outbox().last)
    #expect(row.entity == "project_templates" && row.id == saved)
    #expect(row.data["issues"] == [["title": "First", "milestone": "M1", "children": [["title": "Sub"]]]])

    let doc = try #require(ws.duplicateDocumentTemplate("dt-notes"))
    #expect(ws.documentTemplates[doc]?.name == "Meeting notes (copy)" && ws.documentTemplates[doc]?.body == "## Agenda")
    ws.renameDocumentTemplate(doc, "Standup")
    #expect(ws.documentTemplates[doc]?.name == "Standup")
    ws.deleteDocumentTemplate(doc)
    #expect(ws.documentTemplates[doc] == nil)
}

@Test @MainActor func aNewEmptyPageOffersItsTemplatesAndTakesOne() throws {
    let ws = try fixture()
    #expect(ws.documentTemplates(forDocument: "d1").map(\.id) == ["dt-notes"], "a TNG page is not offered OPS templates")
    #expect(ws.offersTemplates("d1"))
    #expect(!ws.offersTemplates("d2"), "a page with text is not offered templates")
    ws.apply(documentTemplate: "dt-notes", to: "d1")
    let d = try #require(ws.documents["d1"])
    #expect(d.title == "Meeting notes" && d.icon == "📝" && d.body == "## Agenda")
    #expect(!ws.offersTemplates("d1"))
}

// MARK: Wave 9 fixes

@Test @MainActor func aTemplatesColorSurvivesSaveDuplicateAndCreate() throws {
    let ws = try fixture()
    let okr = try #require(ws.projectTemplates["pt-okr"])
    #expect(okr.project.color == "#E5484D")
    // Saving the template unchanged (the editor's Save) keeps the color.
    ws.saveProjectTemplate(id: okr.id, name: okr.name, summary: okr.summary, teamId: okr.teamId, project: okr.project, milestones: okr.milestones, issues: okr.issues)
    let saved = try #require(ws.store.outbox().last)
    #expect(saved.data["project"]?.object?["color"]?.string == "#E5484D", "saving a template keeps its color preset")
    let copy = try #require(ws.duplicateProjectTemplate("pt-okr"))
    #expect(ws.projectTemplates[copy]?.project.color == "#E5484D", "and so does a copy")
    // A preset key this app doesn't know yet is carried through untouched.
    let future = ProjectPresets(json: ["status": "planned", "health": "on_track"])
    #expect(future.json.object?["health"]?.string == "on_track")
    // The New project dialog takes the color and the project is created with it.
    var d = ws.apply(okr, to: NewProjectDraft(teamIds: ["t1"]))
    #expect(d.color == "#E5484D")
    d.name = "Q3 OKRs"
    let id = ws.createProject(from: d)
    #expect(ws.projects[id]?.color == "#E5484D")
}

@Test @MainActor func switchingTemplateKeepsFieldsPickedByHand() throws {
    let ws = try fixture()
    var d = ws.apply(ws.projectTemplates["pt-launch"], to: NewProjectDraft(teamIds: ["t1"]))
    #expect(d.status == .started && d.priority == .high && d.leadId == "u2" && d.memberIds == ["u1", "u2"])
    // I pick a status, a priority, a lead and the members by hand…
    d.status = .paused
    d.priority = .urgent
    d.leadId = "u1"
    d.memberIds = ["u1"]
    // …then switch template: it keeps what I changed and applies the new template's
    // presets only over fields I left alone.
    d = ws.apply(ws.projectTemplates["pt-okr"], to: d)
    #expect(d.status == .paused, "a status picked by hand stays")
    #expect(d.priority == .urgent && d.leadId == "u1" && d.memberIds == ["u1"], "so do priority, lead and members")
    #expect(d.initiativeIds.isEmpty, "the previous template's untouched initiative goes")
    #expect(d.color == "#E5484D")
    // Back to the first template: still mine.
    d = ws.apply(ws.projectTemplates["pt-launch"], to: d)
    #expect(d.status == .paused && d.priority == .urgent && d.leadId == "u1" && d.memberIds == ["u1"])
    #expect(d.initiativeIds == ["in1"] && d.color == nil, "untouched fields follow the template")
    // Untouched fields of a blank dialog take the template's presets.
    var blank = NewProjectDraft(teamIds: ["t1"])
    blank.priority = .low
    blank = ws.apply(ws.projectTemplates["pt-launch"], to: blank)
    #expect(blank.priority == .low && blank.status == .started && blank.leadId == "u2")
}

@Test func deletingATemplateAsksFirst() {
    let p = TemplateDeletePrompt(kind: .project, name: "Feature launch")
    #expect(p.title == "Delete project template “Feature launch”?")
    #expect(p.message.contains("can't be undone") && p.message.contains("Projects already made from it keep"))
    #expect(p.confirm == "Delete")
    let page = TemplateDeletePrompt(kind: .page, name: "Meeting notes")
    #expect(page.title == "Delete page template “Meeting notes”?" && page.message.contains("Pages already made from it keep"))
}

