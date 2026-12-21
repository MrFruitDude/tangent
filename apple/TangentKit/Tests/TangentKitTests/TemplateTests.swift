import Foundation
import Testing
@testable import TangentKit

/// Two teams (I belong to TNG only), labels, a cycle, a project with a milestone, and three
/// templates: a workspace feature request, a TNG bug report with a sub-issue, and a TNG form.
@MainActor
private func templateFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let iso = ISO8601DateFormatter()
    let form: JSON = [
        ["id": "intro", "label": "Tell us what broke.", "type": "instructions"],
        ["id": "summary", "label": "Summary", "type": "text", "required": true, "maps_to": "title"],
        ["id": "details", "label": "What happened?", "type": "textarea", "required": true, "maps_to": "description"],
        ["id": "sev", "label": "Severity", "type": "dropdown", "options": ["Urgent", "Low"], "required": true, "maps_to": "priority"],
        ["id": "platform", "label": "Platform", "type": "dropdown", "options": ["macOS", "iOS"], "required": true],
        ["id": "area", "label": "Area", "type": "checkboxes", "options": ["Bug", "Infra"], "maps_to": "label_ids"],
        ["id": "steps", "label": "Tried already", "type": "checkboxes", "options": ["Restart", "Reinstall"]],
        ["id": "when", "label": "Needed by", "type": "date", "maps_to": "due_date"],
    ]
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "email": "maya@tangent.local", "role": "admin", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "email": "jonas@tangent.local", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 1, "estimates_enabled": true, "estimate_scale": "fibonacci",
                   "default_template_id": "tt", "nonmember_template_id": "tw"],
                  ["id": "t2", "key": "OPS", "name": "Operations", "issue_seq": 0, "default_template_id": "tw", "nonmember_template_id": "tw"]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"], ["id": "m2", "team_id": "t2", "user_id": "u2"]],
        "workflow_states": [
            ["id": "s-back", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-doing", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "o-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 1],
        ],
        "labels": [["id": "l1", "name": "Bug", "color": "#f00"], ["id": "l2", "team_id": "t1", "name": "Infra", "color": "#0f0"],
                   ["id": "l3", "team_id": "t2", "name": "Infra", "color": "#0f0"]],
        "cycles": [["id": "cy1", "team_id": "t1", "number": 4, "starts_at": .string(iso.string(from: Date().addingTimeInterval(-86_400))),
                    "ends_at": .string(iso.string(from: Date().addingTimeInterval(13 * 86_400)))],
                   ["id": "cy2", "team_id": "t1", "number": 5, "starts_at": .string(iso.string(from: Date().addingTimeInterval(13 * 86_400))),
                    "ends_at": .string(iso.string(from: Date().addingTimeInterval(27 * 86_400)))]],
        "projects": [["id": "p1", "name": "Sync engine v1", "identifier": "P-TNG-1", "status": "started", "team_ids": ["t1"], "sort_order": 1]],
        "milestones": [["id": "ms1", "project_id": "p1", "name": "Protocol frozen", "sort_order": 1]],
        "templates": [
            ["id": "tw", "name": "Feature request", "body": "## Problem\n{{Who is blocked?}}", "fields": ["priority": 3, "label_ids": ["l1"]], "kind": "standard", "sort_order": 2],
            ["id": "tt", "name": "Bug report", "team_id": "t1", "kind": "standard", "title": "Bug: ", "body": "## Steps\n1. {{First step}}\n\n## Expected\n{{What should happen}}",
             "fields": ["state_id": "s-todo", "priority": 2, "label_ids": ["l2"], "estimate": 2],
             "children": [["title": "Write a regression test", "fields": ["priority": 4]]], "sort_order": 1],
            ["id": "tf", "name": "Support intake", "team_id": "t1", "kind": "form", "form": form, "sort_order": 3],
        ],
        "issues": [["id": "i1", "team_id": "t1", "number": 1, "title": "Existing", "state_id": "s-doing", "priority": 1, "assignee_id": "u2",
                    "label_ids": ["l1"], "project_id": "p1", "milestone_id": "ms1", "cycle_id": "cy1", "estimate": 3, "sort_order": 1]],
    ], seq: 1)
    return ws
}

// MARK: links (ISS-07, ISS-08)

@Test func newIssueLinksParseFromTheAppSchemeAndTheServer() throws {
    let a = try #require(NewIssueLink.parse(URL(string: "tangent://new?team=TNG&title=Crash%20on%20launch&priority=high&labels=Bug,Infra&colour=red")!))
    #expect(a.values == ["team": "TNG", "title": "Crash on launch", "priority": "high", "labels": "Bug,Infra"], "unknown keys are dropped")
    let b = try #require(NewIssueLink.parse(URL(string: "https://tangent.example/team/OPS/new?team=TNG&title=x")!))
    #expect(b.values["team"] == "OPS", "the path's team wins, as on the server")
    #expect(NewIssueLink.parse(URL(string: "https://tangent.example/new?title=y")!)?.values == ["title": "y"])
    #expect(NewIssueLink.parse(URL(string: "tangent://connect?server=x")!) == nil)
    #expect(NewIssueLink.parse(URL(string: "https://tangent.example/issue/TNG-1")!) == nil)
    // Building and parsing again gives the same values, `+` and line breaks included.
    let c = NewIssueLink(values: ["title": "C++ crash", "description": "## Steps\n1. Open", "team": "TNG"])
    #expect(c.url.absoluteString == "tangent://new?team=TNG&title=C%2B%2B%20crash&description=%23%23%20Steps%0A1.%20Open")
    #expect(NewIssueLink.parse(c.url) == c)
    let web = c.webURL(server: URL(string: "https://tangent.example/")!)
    #expect(web.absoluteString == "https://tangent.example/team/TNG/new?title=C%2B%2B%20crash&description=%23%23%20Steps%0A1.%20Open")
    #expect(NewIssueLink.parse(web) == c)
}

@MainActor @Test func everyPrefillKeyResolvesAgainstTheReplica() throws {
    let ws = try templateFixture()
    let link = NewIssueLink(values: ["team": "tng", "title": "Crash", "description": "Body", "status": "in progress", "priority": "urgent",
                                     "assignee": "jonas@tangent.local", "estimate": "5", "cycle": "current", "labels": "Bug, infra",
                                     "project": "P-TNG-1", "milestone": "Protocol frozen", "links": "https://example.com/a,https://example.com/b"])
    let r = try #require(ws.resolve(link))
    #expect(r.unresolved.isEmpty)
    let f = r.fields
    #expect(f.teamId == "t1" && f.title == "Crash" && f.description == "Body")
    #expect(f.stateId == "s-doing" && f.priority == 1 && f.assigneeId == "u2" && f.estimate == 5 && f.cycleId == "cy1")
    #expect(Set(f.labelIds) == ["l1", "l2"], "label names match the team's own label")
    #expect(f.projectId == "p1" && f.milestoneId == "ms1")
    #expect(f.links == ["https://example.com/a", "https://example.com/b"])
    #expect(f.source == "link")
    // Other spellings: ids, numbers, status types, "me", first names, the next cycle, project names.
    let g = try #require(ws.resolve(NewIssueLink(values: ["team": "Tangent Core", "status": "todo", "priority": "4", "assignee": "me", "cycle": "next",
                                                         "project": "sync engine v1", "estimate": "2"]))).fields
    #expect(g.stateId == "s-todo" && g.priority == 4 && g.assigneeId == "u1" && g.cycleId == "cy2" && g.projectId == "p1" && g.estimate == 2)
    #expect(ws.resolve(NewIssueLink(values: ["assignee": "Jonas"]))?.fields.assigneeId == "u2")
    #expect(ws.resolve(NewIssueLink(values: ["milestone": "Protocol frozen"]))?.fields.projectId == "p1", "a milestone brings its project")
    // What matches nothing is reported, and the rest still applies.
    let bad = try #require(ws.resolve(NewIssueLink(values: ["team": "NOPE", "status": "Shipped", "priority": "soon", "assignee": "nobody", "estimate": "4",
                                                           "cycle": "99", "labels": "Bug,Ghost", "project": "Moon", "links": "javascript:alert(1),https://ok.example",
                                                           "template": "Nope", "title": "Still here"])))
    #expect(bad.unresolved == ["team", "template", "status", "priority", "assignee", "estimate", "cycle", "labels", "project", "links"])
    #expect(bad.fields.teamId == "t1", "no such team: my first team")
    #expect(bad.fields.title == "Still here" && bad.fields.labelIds == ["l1"] && bad.fields.links == ["https://ok.example"])
    // Another team's label of the same name is that team's own.
    #expect(ws.resolve(NewIssueLink(values: ["team": "OPS", "labels": "Infra"]))?.fields.labelIds == ["l3"])
}

@MainActor @Test func aTemplateKeyAppliesFirstAndOtherKeysWin() throws {
    let ws = try templateFixture()
    let r = try #require(ws.resolve(NewIssueLink(values: ["template": "bug report", "priority": "low"])))
    #expect(r.template?.id == "tt")
    #expect(r.fields.templateId == "tt" && r.fields.title == "Bug: " && r.fields.description.hasPrefix("## Steps"))
    #expect(r.fields.stateId == "s-todo" && r.fields.labelIds == ["l2"] && r.fields.estimate == 2)
    #expect(r.fields.priority == 4, "the link's own priority overrides the template's")
    #expect(r.fields.teamId == "t1", "a team template brings its team")
}

@MainActor @Test func copiedLinksReopenTheSameComposer() throws {
    let ws = try templateFixture()
    var f = IssueFields(teamId: "t1")
    f.title = "Crash + hang"
    f.description = "Steps:\n1. Open"
    f.stateId = "s-doing"; f.priority = 2; f.assigneeId = "u2"; f.labelIds = ["l1", "l2"]; f.projectId = "p1"; f.milestoneId = "ms1"
    f.cycleId = "cy1"; f.estimate = 3; f.links = ["https://example.com"]; f.templateId = "tt"
    let link = ws.newIssueLink(for: f)
    #expect(link.values["assignee"] == "jonas@tangent.local" && link.values["project"] == "P-TNG-1" && link.values["template"] == "Bug report")
    let parsed = try #require(NewIssueLink.parse(link.url))
    let back = try #require(ws.resolve(parsed)).fields
    #expect(back.teamId == f.teamId && back.title == f.title && back.description == f.description && back.stateId == f.stateId)
    #expect(back.priority == f.priority && back.assigneeId == f.assigneeId && Set(back.labelIds) == Set(f.labelIds))
    #expect(back.projectId == f.projectId && back.milestoneId == f.milestoneId && back.cycleId == f.cycleId && back.estimate == f.estimate)
    #expect(back.links == f.links && back.templateId == "tt")
    // From the current issue: its properties, never its title or text.
    let like = try #require(ws.newIssueLink(like: "i1"))
    #expect(like.values["title"] == nil && like.values["description"] == nil)
    let again = try #require(ws.resolve(like)).fields
    #expect(again.stateId == "s-doing" && again.priority == 1 && again.assigneeId == "u2" && again.labelIds == ["l1"])
    #expect(again.projectId == "p1" && again.milestoneId == "ms1" && again.cycleId == "cy1" && again.estimate == 3)
    // From a template: its name and team.
    #expect(ws.newIssueLink(template: "tt")?.values == ["template": "Bug report", "team": "TNG"])
    #expect(ws.newIssueLink(template: "tw")?.values == ["template": "Feature request"])
}

// MARK: templates (ISS-44, ISS-46, ISS-47, ISS-49)

@MainActor @Test func applyingTemplatesFillsTheComposerWithoutClobberingIt() throws {
    let ws = try templateFixture()
    var f = IssueFields(teamId: "t1")
    f.title = "Typed first"
    f.labelIds = ["l1"]
    let bug = try #require(ws.templates["tt"])
    let applied = ws.apply(bug, to: f)
    #expect(applied.title == "Typed first", "a typed title stays")
    #expect(applied.description == bug.body && applied.stateId == "s-todo" && applied.priority == 2 && applied.estimate == 2)
    #expect(applied.labelIds == ["l1", "l2"], "labels add to what was picked")
    #expect(applied.templateId == "tt")
    // A team template moves the composer into its team; a workspace one works anywhere.
    let moved = ws.apply(bug, to: IssueFields(teamId: "t2"))
    #expect(moved.teamId == "t1" && moved.stateId == "s-todo")
    let feature = ws.apply(try #require(ws.templates["tw"]), to: IssueFields(teamId: "t2"))
    #expect(feature.teamId == "t2" && feature.labelIds == ["l1"] && feature.priority == 3)
    #expect(ws.templates(for: "t2").map(\.id) == ["tw"], "OPS sees only the workspace template")
    #expect(ws.templates(for: "t1").map(\.id) == ["tt", "tf", "tw"], "team templates first, in order")
}

@Test func placeholdersAreFoundAndStrippedWhenUnfilled() {
    let body = "## Steps\n1. {{First step}}\n\n## Expected\nIt {{should}} work {{ ok }}\n{{broken\nline}}"
    #expect(Placeholders.prompts(in: body) == ["First step", "should", "ok"])
    #expect(Placeholders.strip(body) == "## Steps\n1.\n\n## Expected\nIt  work\n{{broken\nline}}")
    #expect(Placeholders.strip("Bug: {{area}}") == "Bug:")
    #expect(Placeholders.strip("No prompts") == "No prompts")
}

@MainActor @Test func creatingFromATemplateMakesItsSubIssuesInOneBatch() throws {
    let ws = try templateFixture()
    var f = ws.apply(try #require(ws.templates["tt"]), to: IssueFields(teamId: "t1"))
    f.title = "Bug: sidebar"
    f.description = f.description.replacingOccurrences(of: "{{First step}}", with: "Open the app")
    f.links = ["https://example.com/log", "ftp://nope"]
    f.source = "link"
    let before = ws.store.outboxCount()
    let id = ws.createIssue(from: f, children: try #require(ws.templates["tt"]).children)
    let issue = try #require(ws.issues[id])
    #expect(issue.title == "Bug: sidebar")
    #expect(issue.description == "## Steps\n1. Open the app\n\n## Expected", "the unfilled prompt is gone")
    #expect(issue.templateId == "tt" && issue.source == "link" && issue.estimate == 2 && issue.stateId == "s-todo")
    let kids = ws.issues.values.filter { $0.parentId == id }
    #expect(kids.map(\.title) == ["Write a regression test"])
    #expect(kids.first?.priority == .low && kids.first?.templateId == "tt" && kids.first?.teamId == "t1")
    let out = ws.store.outbox().suffix(ws.store.outboxCount() - before)
    #expect(out.map(\.entity) == ["issues", "issues", "attachments"], "issue and sub-issue together, then the one http link")
}

@MainActor @Test func formTemplatesMapAnswersAndRequireWhatTheyMust() throws {
    let ws = try templateFixture()
    let form = try #require(ws.templates["tf"])
    var f = ws.apply(form, to: IssueFields(teamId: "t1"))
    var r = ws.composeForm(form, f)
    #expect(r.missing == ["Summary", "What happened?", "Severity", "Platform"])
    f.formValues = ["summary": ["Sync stalls"], "details": ["It stops after sleep."], "sev": ["Urgent"], "platform": ["iOS"],
                    "area": ["Bug", "Infra"], "steps": ["Restart", "Reinstall"], "when": ["2026-12-20"]]
    r = ws.composeForm(form, f)
    #expect(r.missing.isEmpty)
    #expect(r.fields.title == "Sync stalls" && r.fields.priority == 1 && Set(r.fields.labelIds) == ["l1", "l2"] && r.fields.dueDate == "2026-12-20")
    #expect(r.fields.description == "It stops after sleep.\n\n**Platform**\niOS\n\n**Tried already**\n- Restart\n- Reinstall")
    #expect(r.fields.source == "form" && r.fields.templateId == "tf")
    let id = ws.createIssue(from: r.fields)
    #expect(ws.issues[id]?.source == "form" && ws.issues[id]?.dueDate == "2026-12-20")
}

@MainActor @Test func defaultTemplatesDependOnMembership() throws {
    let ws = try templateFixture()
    #expect(ws.defaultTemplate(team: "t1")?.id == "tt", "I am a member of TNG")
    #expect(ws.defaultTemplate(team: "t2")?.id == "tw", "OPS's template for non-members")
    ws.meId = "u2"
    #expect(ws.defaultTemplate(team: "t1")?.id == "tw", "Jonas is not in TNG")
}

// MARK: drafts (ISS-09, ISS-10)

@MainActor @Test func theComposerStashesOnThisDeviceAndComesBack() throws {
    let ws = try templateFixture()
    #expect(ws.stashedComposer() == nil)
    var f = IssueFields(teamId: "t1")
    ws.stashComposer(f)
    #expect(ws.stashedComposer() == nil, "nothing typed: nothing kept")
    f.title = "Half a thought"
    f.labelIds = ["l1"]
    f.formValues = ["summary": ["x"]]
    ws.stashComposer(f)
    #expect(ws.stashedComposer() == f)
    // It lives in this device's store, so a new replica on the same store finds it.
    let again = Workspace(store: ws.store)
    again.replaceAll(entities: ["teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]]], seq: 1)
    #expect(again.stashedComposer()?.title == "Half a thought")
    // A team that went away drops it; nil forgets it.
    again.replaceAll(entities: ["teams": [["id": "t9", "key": "NEW", "name": "New"]]], seq: 2)
    #expect(again.stashedComposer() == nil)
    ws.stashComposer(nil)
    #expect(ws.store.meta("composer_autodraft") == nil)
}

@MainActor @Test func savedDraftsSyncAndReopen() async throws {
    let ws = try templateFixture()
    var f = IssueFields(teamId: "t1")
    f.title = "Plan"
    f.description = "Later"
    f.priority = 2
    f.labelIds = ["l2"]
    f.templateId = "tt"
    let id = ws.saveIssueDraft(f)
    let d = try #require(ws.drafts[id])
    #expect(d.kind == .issue && d.title == "Plan" && d.body == "Later" && d.userId == "u1")
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.entity == "drafts" && sent.kind == "create" && sent.data["fields"]?.object?["priority"] == 2)
    #expect(ws.fields(of: d) == f, "reopening gives the composer back")
    var g = f
    g.title = "Plan v2"
    ws.saveIssueDraft(g, id: id)
    #expect(ws.drafts[id]?.title == "Plan v2" && ws.store.outbox().last?.kind == "update")
    #expect(ws.myDrafts.map(\.id) == [id])
    // Unsent comments: kept, edited in place, dropped when emptied.
    ws.saveCommentDraft(issueId: "i1", body: "Half a reply")
    let c = try #require(ws.commentDraft(issueId: "i1"))
    #expect(c.kind == .comment && c.teamId == "t1")
    try await Task.sleep(for: .milliseconds(5))  // the local clock orders edits
    ws.saveCommentDraft(issueId: "i1", body: "A whole reply")
    #expect(ws.commentDraft(issueId: "i1")?.id == c.id && ws.commentDraft(issueId: "i1")?.body == "A whole reply")
    #expect(ws.myDrafts.first?.id == c.id, "the last edited first")
    ws.saveCommentDraft(issueId: "i1", body: "  ")
    #expect(ws.commentDraft(issueId: "i1") == nil)
    ws.deleteDraft(id)
    #expect(ws.myDrafts.isEmpty)
}

// MARK: template editor (ISS-44, ISS-45, ISS-47)

@MainActor @Test func templateFormRoundTripsEstimateMilestoneAndDueDate() throws {
    let ws = try templateFixture()
    var form = TemplateForm(teamId: "t1")
    form.name = "Spike"
    form.fields.estimate = 8
    form.setProject("p1", in: ws)
    form.fields.milestoneId = "ms1"
    form.fields.dueDate = "2026-12-20"
    let id = ws.saveTemplate(form)
    let sent = try #require(ws.store.outbox().last?.data["fields"]?.object)
    #expect(sent["estimate"] == 8 && sent["project_id"] == "p1" && sent["milestone_id"] == "ms1" && sent["due_date"] == "2026-12-20")
    let saved = try #require(ws.templates[id])
    var back = TemplateForm(saved)
    #expect(back.fields.estimate == 8 && back.fields.projectId == "p1" && back.fields.milestoneId == "ms1" && back.fields.dueDate == "2026-12-20")
    // Editing keeps them: the form reopened and saved again sends the same presets.
    back.name = "Spike v2"
    ws.saveTemplate(back)
    #expect(ws.templates[id]?.fields == form.fields && ws.templates[id]?.name == "Spike v2")
}

@MainActor @Test func templateTeamChangeKeepsWhatTheNewTeamAllows() throws {
    let ws = try templateFixture()
    // OPS counts on a linear scale (1-5); TNG on Fibonacci (1, 2, 3, 5, 8).
    ws.setEstimateSettings(team: "t2", EstimateSettings(enabled: true, scale: .linear))
    var form = TemplateForm(teamId: "t1")
    form.fields.stateId = "s-todo"
    form.fields.cycleId = "cy1"
    form.fields.estimate = 2
    form.fields.labelIds = ["l1", "l2"]
    form.fields.priority = 2
    form.setProject("p1", in: ws)
    form.fields.milestoneId = "ms1"
    form.fields.dueDate = "2026-12-20"
    form.children = [TemplateChild(title: "Test", fields: { var p = IssuePresets(); p.stateId = "s-doing"; p.estimate = 8; p.priority = 4; return p }())]
    form.setTeam("t2", in: ws)
    #expect(form.fields.estimate == 2, "2 is on OPS's scale too")
    #expect(form.fields.stateId == nil && form.fields.cycleId == nil, "TNG's status and cycle do not exist in OPS")
    #expect(form.fields.labelIds == ["l1", "l3"], "the workspace label stays; TNG's Infra becomes OPS's Infra")
    #expect(form.fields.priority == 2 && form.fields.projectId == "p1" && form.fields.milestoneId == "ms1" && form.fields.dueDate == "2026-12-20")
    #expect(form.children[0].fields.stateId == nil && form.children[0].fields.estimate == nil && form.children[0].fields.priority == 4,
            "sub-issue presets follow the same rules")
    // A value off the new scale goes; the rest stays.
    var big = TemplateForm(teamId: "t1")
    big.fields.estimate = 8
    big.fields.priority = 1
    big.setTeam("t2", in: ws)
    #expect(big.fields.estimate == nil && big.fields.priority == 1)
    // A workspace template still takes no team-only preset.
    form.setTeam(nil, in: ws)
    #expect(form.fields.estimate == nil && form.fields.stateId == nil && form.fields.cycleId == nil && form.fields.labelIds == ["l1"])
    #expect(form.fields.projectId == "p1" && form.fields.milestoneId == "ms1" && form.fields.dueDate == "2026-12-20")
}

@MainActor @Test func templateProjectChangeClearsAForeignMilestone() throws {
    let ws = try templateFixture()
    let p2 = ws.createProject(name: "Search")
    let ms2 = ws.createMilestone(projectId: p2, name: "Beta")
    var form = TemplateForm(teamId: "t1")
    form.setProject("p1", in: ws)
    form.fields.milestoneId = "ms1"
    form.setProject("p1", in: ws)
    #expect(form.fields.milestoneId == "ms1", "the same project keeps its milestone")
    form.setProject(p2, in: ws)
    #expect(form.fields.projectId == p2 && form.fields.milestoneId == nil, "ms1 belongs to p1")
    form.fields.milestoneId = ms2
    form.setProject(nil, in: ws)
    #expect(form.fields.projectId == nil && form.fields.milestoneId == nil)
}

@MainActor @Test func templateEditorOffersTheTeamScaleAndTheProjectMilestones() throws {
    let ws = try templateFixture()
    var form = TemplateForm(teamId: "t1")
    #expect(form.estimateOptions(in: ws)?.values == [1, 2, 3, 5, 8] && form.estimateOptions(in: ws)?.scale == .fibonacci)
    form.setEstimate(4, in: ws)
    #expect(form.fields.estimate == nil, "4 is not on a Fibonacci scale")
    form.setEstimate(5, in: ws)
    #expect(form.fields.estimate == 5)
    form.setMilestone("ms1", in: ws)
    #expect(form.fields.milestoneId == nil && form.milestoneOptions(in: ws).isEmpty, "no project preset: no milestone")
    form.setProject("p1", in: ws)
    #expect(form.milestoneOptions(in: ws).map(\.id) == ["ms1"])
    form.setMilestone("ms1", in: ws)
    #expect(form.fields.milestoneId == "ms1")
    let day = try #require(DueBadge.parseDay("2026-12-20"))
    form.setDueDate(day)
    #expect(form.fields.dueDate == "2026-12-20")
    form.setDueDate(nil)
    #expect(form.fields.dueDate == nil)
    // OPS does not use estimates; a workspace template has no scale at all.
    #expect(TemplateForm(teamId: "t2").estimateOptions(in: ws) == nil && TemplateForm(teamId: nil).estimateOptions(in: ws) == nil)
}

// MARK: agent preset (ISS-47) and sub-teams (ISS-45)

/// TNG and its sub-team APP (which uses TNG's workflow), Coder (an agent working in TNG and
/// APP), Helper (an agent in every team) and Chatty (mention-only). TNG's "Fix it" template
/// presets Coder, and a TNG form offers TNG's label.
@MainActor
private func agentFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true],
                  ["id": "a1", "name": "Coder", "kind": "system", "active": true, "agent": ["teams": ["t1", "t3"], "assignable": true]],
                  ["id": "a2", "name": "Helper", "kind": "system", "active": true, "agent": ["assignable": true]],
                  ["id": "a3", "name": "Chatty", "kind": "system", "active": true, "agent": ["assignable": false, "mentionable": true]]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 0],
                  ["id": "t2", "key": "OPS", "name": "Operations", "issue_seq": 0],
                  ["id": "t3", "key": "APP", "name": "Apple Apps", "issue_seq": 0, "parent_team_id": "t1", "inherit_workflow": true]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"], ["id": "m3", "team_id": "t3", "user_id": "u1"]],
        "workflow_states": [["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
                            ["id": "o-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 1],
                            ["id": "a-todo", "team_id": "t3", "name": "Todo", "type": "unstarted", "position": 1, "inherited_from": "s-todo"]],
        "labels": [["id": "l-reg", "team_id": "t1", "name": "Regression", "color": "#f00"]],
        "templates": [
            ["id": "fix", "name": "Fix it", "team_id": "t1", "kind": "standard", "title": "Fix: ",
             "fields": ["delegate_id": "a1", "assignee_id": "u1", "state_id": "s-todo", "label_ids": ["l-reg"]],
             "children": [["title": "Add a test", "fields": ["delegate_id": "a1"]]], "sort_order": 1],
            ["id": "intake", "name": "Crash intake", "team_id": "t1", "kind": "form", "sort_order": 2, "form": [
                ["id": "summary", "label": "Summary", "type": "text", "required": true, "maps_to": "title"],
                ["id": "area", "label": "Area", "type": "checkboxes", "options": ["Regression"], "maps_to": "label_ids"]]],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func templatesPresetTheAgentAnIssueIsDelegatedTo() throws {
    let ws = try agentFixture()
    let t = try #require(ws.templates["fix"])
    #expect(t.fields.delegateId == "a1")
    #expect(IssuePresets(json: t.fields.json).delegateId == "a1", "the preset round-trips")
    // Applying it delegates the composer to Coder while Maya stays the assignee.
    let f = ws.apply(t, to: IssueFields(teamId: "t1"))
    #expect(f.delegateId == "a1" && f.assigneeId == "u1")
    // A team the agent cannot work in keeps no delegate.
    var other = t
    other.teamId = nil
    #expect(ws.apply(other, to: IssueFields(teamId: "t2")).delegateId == nil)
    // Created: the issue and its sub-issue carry the delegate in the same batch.
    let id = ws.createIssue(from: f, children: t.children)
    #expect(ws.issues[id]?.delegateId == "a1")
    let child = try #require(ws.issues.values.first { $0.parentId == id })
    #expect(child.delegateId == "a1")
    // The editor offers agents that work in the template's team, and every-team agents for a
    // workspace template; moving the template drops an agent the new team does not have.
    var form = TemplateForm(t)
    #expect(form.agentOptions(in: ws).map(\.id) == ["a1", "a2"])
    form.setTeam("t2", in: ws)
    #expect(form.fields.delegateId == nil && form.children[0].fields.delegateId == nil)
    #expect(form.agentOptions(in: ws).map(\.id) == ["a2"])
    form.fields.delegateId = "a2"
    form.setTeam(nil, in: ws)
    #expect(form.fields.delegateId == "a2", "Helper works in every team")
    #expect(form.agentOptions(in: ws).map(\.id) == ["a2"], "a workspace template takes only an every-team agent")
}

@MainActor @Test func subTeamsFileFromTheParentsTemplatesAndForms() throws {
    let ws = try agentFixture()
    // APP (under TNG) is offered TNG's templates and stays APP when one is picked: status on
    // APP's mirror, TNG's label, the agent (it works in APP too).
    #expect(ws.templates(for: "t3").map(\.id) == ["fix", "intake"])
    let f = ws.apply(ws.templates["fix"]!, to: IssueFields(teamId: "t3"))
    #expect(f.teamId == "t3" && f.stateId == "a-todo" && f.labelIds == ["l-reg"] && f.delegateId == "a1")
    // A parent's form maps the parent's label for a sub-team's issue.
    var answers = IssueFields(teamId: "t3")
    answers.formValues = ["summary": ["App crashes"], "area": ["Regression"]]
    let r = ws.composeForm(ws.templates["intake"]!, answers)
    #expect(r.missing.isEmpty && r.fields.title == "App crashes" && r.fields.labelIds == ["l-reg"])
}

/// Wave 27 fix: once a template's agent is uninstalled, the editor shows it as unavailable with
/// the reason, and saving drops it (template and sub-issue) instead of sending a stale agent the
/// server refuses.
@MainActor @Test func aTemplatesUninstalledAgentShowsUnavailableAndIsDroppedOnSave() throws {
    let ws = try agentFixture()
    var form = TemplateForm(try #require(ws.templates["fix"]))
    #expect(form.unavailableAgent(in: ws) == nil, "Coder works in TNG")
    // Coder is uninstalled: its user stays (deactivated), without the agent record.
    ws.apply(ops: [Op(seq: 2, entity: "users", id: "a1", kind: "upsert", data: ["id": "a1", "name": "Coder", "kind": "system", "active": false])])
    form = TemplateForm(try #require(ws.templates["fix"]))
    let gone = try #require(form.unavailableAgent(in: ws))
    #expect(gone.id == "a1" && gone.name == "Coder")
    #expect(gone.reason == "Coder is no longer installed. It will be removed when you save.")
    form.fields.priority = 2
    ws.saveTemplate(form)
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.data["fields"]?.object?["delegate_id"] == nil, "the stale agent is not sent")
    #expect(sent.data["fields"]?.object?["priority"] == 2, "the other change is")
    #expect(sent.data["children"]?.array?.first?.object?["fields"]?.object?["delegate_id"] == nil)
    // Reasons for an agent that is still installed but can't be preset here.
    var chatty = TemplateForm(teamId: "t1")
    chatty.fields.delegateId = "a3"
    #expect(chatty.unavailableAgent(in: ws)?.reason == "Chatty can only be mentioned, not delegated issues. It will be removed when you save.")
    var ops = TemplateForm(teamId: "t2")
    ops.fields.delegateId = "a2"
    #expect(ops.unavailableAgent(in: ws) == nil, "Helper works in every team")
}

/// Wave 27 fix: leaving a template in the composer ("No template", or another one) takes back
/// what it set that nobody changed, the agent included; what the filer picked stays.
@MainActor @Test func leavingATemplateClearsWhatItSetIncludingTheAgent() throws {
    let ws = try agentFixture()
    let t = try #require(ws.templates["fix"])
    var start = IssueFields(teamId: "t1")
    start.priority = 3
    var f = ws.apply(t, to: start)
    #expect(f.delegateId == "a1" && f.assigneeId == "u1" && f.stateId == "s-todo" && f.labelIds == ["l-reg"] && f.title == "Fix: ")
    let none = ws.unapply(t, from: f)
    #expect(none.delegateId == nil, "the template's agent goes with it")
    #expect(none.assigneeId == nil && none.labelIds.isEmpty && none.title.isEmpty && none.templateId == nil)
    #expect(none.stateId == ws.defaultState(team: "t1")?.id)
    #expect(none.priority == 3, "the template did not set the priority, so it stays")
    // A value the filer changed after picking the template stays.
    f.delegateId = "a2"
    f.title = "Fix: login loops"
    let kept = ws.unapply(t, from: f)
    #expect(kept.delegateId == "a2" && kept.title == "Fix: login loops")
}

@MainActor @Test func oldStashesWithoutADelegateStillDecode() throws {
    let old = #"{"teamId":"t1","title":"Half","description":"","priority":0,"labelIds":[],"links":[],"formValues":{}}"#
    let f = try JSONDecoder().decode(IssueFields.self, from: Data(old.utf8))
    #expect(f.title == "Half" && f.delegateId == nil)
}
