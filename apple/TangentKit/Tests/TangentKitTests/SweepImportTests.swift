import Foundation
import Testing
@testable import TangentKit

/// IMP-19: a Linear review that brings two teams, people with their source role, and a run
/// summary with page versions, discussions and initiative updates (`server/src/imports/mod.rs`).
private let linearReview = """
{"id":"imp2","source":"linear","source_name":"Linear","status":"review","created_at":"2026-12-01T12:00:00.000Z",
 "suggested_team":{"name":"Platform","key":"PLT"},"more_teams":[{"name":"Web","key":"WEB","issues":1,"projects":1,"cycles":0,"views":1}],
 "counts":{"issues":2,"documents":3,"document_versions":2,"discussion_comments":7,"initiative_updates":1},
 "people":[{"id":"u-eve","name":"Eve Engineer","email":"eve@example.com","role":"admin","issues":2,"suggestion":{"action":"invite","email":"eve@example.com"}},
           {"id":"u-gus","name":"Gus Guest","email":"gus@example.com","role":"guest","issues":0,"suggestion":{"action":"invite","email":"gus@example.com"}},
           {"id":"u-max","name":"Max","email":null,"role":"member","issues":1,"suggestion":{"action":"skip"}}],
 "issues":[{"id":"p7","key":"PLT-7","title":"Rate limits","state":"Todo","state_type":"unstarted","closed":false,"stale":false,"archived":false,"already_imported":false},
           {"id":"w3","key":"WEB-3","title":"Handle limits","state":"Todo","state_type":"unstarted","closed":false,"stale":false,"archived":false,"already_imported":false}],"warnings":[],
 "summary":{"issues":4,"teams":[{"key":"PLT","name":"Platform","issues":3},{"key":"WEB","name":"Web","issues":1}],"document_versions":2,"discussion_comments":7,"initiative_updates":1},
 "can_undo":true}
"""

@Test func linearReviewsListFurtherTeamsAndSourceRoles() throws {
    let r = try JSONDecoder().decode(ImportReview.self, from: Data(linearReview.utf8))
    #expect(r.moreTeams.map(\.key) == ["WEB"])
    #expect(r.teamsLine == "Also brings Web (WEB): 1 issue, 1 project, 1 view, each into a new team")
    var plan = ImportPlan(source: .linear)
    plan.received(r)
    #expect(plan.runBody()["issue_ids"] == .array([.string("p7"), .string("w3")]))
    #expect(plan.confirmLines(teamName: "").first?.contains("Web") == true)
    #expect(r.destinationLabel == "2 teams")
    plan.excluded.insert("w3")
    #expect(plan.runBody()["issue_ids"] == .array([.string("p7")]))
    #expect(r.people.map(\.roleNote) == ["Admin in Linear", "Guest in Linear", nil])
    #expect(r.doneTeamsLine == "Teams: Platform (3 issues), Web (1 issue)")
    #expect(r.discussionLines == ["2 earlier page versions", "7 discussion comments", "1 initiative update"])
}

@Test func reviewsWithoutFurtherTeamsSayNothingAboutThem() throws {
    let json = linearReview.replacingOccurrences(of: #""more_teams":[{"name":"Web","key":"WEB","issues":1,"projects":1,"cycles":0,"views":1}],"#, with: "")
    let r = try JSONDecoder().decode(ImportReview.self, from: Data(json.utf8))
    #expect(r.moreTeams.isEmpty && r.teamsLine == nil)
}

/// AI-47: how similar issues are found (`GET /api/triage-ai/similarity`).
@Test func similarityReadsWhichComparisonRuns() throws {
    let s = try TriageSimilarity.decode(Data(#"{"mode":"semantic","provider_id":"p1","provider":"Embeddings","model":"embed-small","min_similarity":0.55,"kinds":["openai","openai_compatible"]}"#.utf8))
    #expect(s.semantic && s.providerId == "p1" && s.model == "embed-small")
    #expect(s.line == "By meaning, with embed-small on Embeddings")
    let w = try TriageSimilarity.decode(Data(#"{"mode":"wording","provider_id":null,"model":null,"min_similarity":0.55,"kinds":["openai","openai_compatible"]}"#.utf8))
    #expect(!w.semantic && w.line == "By shared wording (built in)")
    #expect(TriageSimilarity.servesEmbeddings("openai_compatible") && !TriageSimilarity.servesEmbeddings("anthropic"))
    #expect(TriageSimilarity.body(providerId: "p1", model: "  embed-small ")["model"] as? String == "embed-small")
    #expect(TriageSimilarity.body(providerId: nil, model: "x")["provider_id"] is NSNull)
}

@Test func workspaceViewReviewDistinguishesCandidatesFromImportedViews() throws {
    func review(_ summary: String) throws -> ImportReview {
        let payload = linearReview
            .replacingOccurrences(of: #""counts":{"#, with: #""counts":{"views":8,"workspace_views":4,"#)
            .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"# + summary + ",")
        return try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    }
    let mixed = try review(#""views":6,"workspace_views":3"#)
    var plan = ImportPlan(source: .linear)
    plan.received(mixed)
    #expect(plan.confirmLines(teamName: "Core").contains("Up to 8 views with matching filters"))
    #expect(mixed.workspaceViewNote == "Includes 4 shared workspace views. Results are limited to the destination teams.")
    #expect(mixed.importedViewsLine == "3 team views and 3 workspace views")
    #expect(try review(#""views":1,"workspace_views":1"#).importedViewsLine == "1 workspace view")
    #expect(try review(#""views":0,"workspace_views":0"#).importedViewsLine == nil)
    #expect(try review(#""views":2"#).importedViewsLine == "2 views")
    let old = try JSONDecoder().decode(ImportReview.self, from: Data(linearReview.utf8))
    #expect(old.workspaceViewNote == nil && old.importedViewsLine == nil)
}

@Test func importedTimelinePreservesSimultaneousEditsAndInterleavesComments() throws {
    let entries = try JSONDecoder().decode([ImportsAPI.HistoryEntry].self, from: Data("""
    [{"at":"2026-11-12T09:00:00.000Z","text":"First"},
     {"at":"2026-11-20T10:00:00.000Z","actor":"SLA monitor","text":"SLA breached"},
     {"at":"2026-11-22T10:00:00.000Z","actor":"Ada","text":"Changed priority"},
     {"at":"2026-11-22T10:00:00.000Z","actor":"Eve, Ada","text":"Updated the description"}]
    """.utf8))
    let comment = try #require(Comment(row: ["id":"c1", "issue_id":"w3", "body":"Test", "created_at":"2026-11-21T10:00:00.000Z"]))
    let native = HistoryEntry(kind: "changed", at: "2026-12-01T09:00:00.000Z", actorId: nil, field: "state_id", from: nil, to: nil)
    func order(_ visible: Int, commentsOnly: Bool = false) -> [String] {
        IssueActivityItem.timeline(changes: [.change(native, "Completed")], comments: [comment], imported: entries,
                                   visible: visible, commentsOnly: commentsOnly).map(\.id)
    }
    #expect(order(3) == ["i:1", "c:c1", "i:2", "i:3", "h:" + native.id])
    #expect(order(28) == ["i:0"] + order(3))
    #expect(order(0) == ["c:c1", "h:" + native.id])
    #expect(order(28, commentsOnly: true) == ["c:c1"])
    #expect(IssueActivityItem.timeline(changes: [], comments: [], imported: entries, visible: 3, commentsOnly: true).isEmpty)
}

@Test func importedAdminAndOwnerInvitationsAreMembers() throws {
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(linearReview.utf8))
    #expect(review.people.map(\.invitationLabel) == ["Invite as member", "Invite as guest", "Invite as member"])
    var owner = review.people[0]
    owner.role = "owner"
    #expect(owner.roleNote == "Owner in Linear")
    #expect(owner.invitationLabel == "Invite as member")
    owner.role = nil
    #expect(owner.invitationLabel == "Invite")
}

@Test func linearPrivateViewsAreExplicitAndReportedSeparately() throws {
    var values = ["team": "all", "token": "fixture"]
    #expect(try ImportSource.linear.connectBody(values).get()["private_views"] == nil)
    values["private_views"] = "on"
    #expect(try ImportSource.linear.connectBody(values).get()["private_views"] == .bool(true))
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""counts":{"private_views":4,"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"views":3,"private_views":1,"pending_private_views":2,"skipped_private_views":1,"workspace_views":1,"#)
    let result = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    #expect(result.privateViewNote?.contains("4 private views") == true)
    #expect(result.importedViewsLine == "1 team view and 1 workspace view")
    #expect(result.privateViewOutcome == "Private views · 1 imported, 2 awaiting sign-up, 1 skipped")
}

@Test func linearTeamSelectionPinsIdsAndResetsWhenCredentialsChange() throws {
    var plan = ImportPlan(source: .linear)
    plan.values = ["token": "source", "base_url": "https://fixture.test"]
    #expect(plan.needsTeamList)
    let teams: [ImportPlan.LinearTeam] = [.init(id: "p", name: "Platform", key: "PLT"), .init(id: "w", name: "Web", key: "WEB")]
    plan.loadedLinearTeams(teams)
    #expect(!plan.needsTeamList)
    #expect(throws: ImportSource.Problem.self) { try plan.connectionBody().get() }
    plan.selectTeam("w", selected: true)
    let subset = try plan.connectionBody().get()
    #expect(subset["team_ids"] == .array(["w"]))
    #expect(subset["team"] != "all")
    plan.selectAllTeams(true)
    let all = try plan.connectionBody().get()
    #expect(all["team_ids"] == .array(["p", "w"]))
    #expect(all["team"] == "all")
    plan.loadedLinearTeams([teams[1], .init(id: "n", name: "New", key: "NEW")])
    #expect(plan.selectedTeams == ["w"])
    plan.values["token"] = "changed"
    #expect(plan.needsTeamList && plan.selectedTeams.isEmpty)
    plan.values["team"] = "PLT"
    #expect(try plan.connectionBody().get()["team"] == "PLT")
}

@Test func everyLinearDestinationGetsAUniqueEditableKey() throws {
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(linearReview.utf8))
    var plan = ImportPlan(source: .linear)
    plan.received(review)
    plan.suggestLinearDestinations(usedKeys: ["PLT", "PLT2", "WEB"])
    plan.step = .team
    #expect(plan.newTeamKey == "PLT3")
    #expect(plan.extraDestinations["WEB"]?.key == "WEB2")
    plan.extraDestinations["WEB"]?.key = "plt3"
    #expect(plan.blocker() == "Another team uses PLT3.")
    plan.teamId = "existing"
    #expect(plan.blocker(teamKeys: ["PLT3"]) == "Another team uses PLT3.")
    plan.extraDestinations["WEB"]?.key = " cli "
    plan.extraDestinations["WEB"]?.name = "Client"
    plan.received(review)
    #expect(plan.blocker() == nil)
    #expect(plan.runBody()["more_teams"] == ["WEB": ["new_team": ["name": "Client", "key": "CLI"]]])
    #expect(plan.confirmLines(teamName: "Core")[0].contains("Client (CLI)"))
}

@Test func linearWorkflowPreviewCountsOnlyNewDestinations() throws {
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""workflows":[{"key":"PLT","statuses":9,"default":"Ready to build","triage":true,"priority_required":true,"scale":"linear","extended":false,"allow_zero":true},{"key":"WEB","statuses":5,"default":"Todo","triage":false,"priority_required":false,"scale":"tshirt","extended":true,"allow_zero":false}],"counts":{"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"workflows":2,"workflow_statuses":14,"#)
    let r = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    #expect(r.workflows[0].detail.contains("Ready to build"))
    #expect(r.workflows[0].detail.contains("Triage requires priority"))
    #expect(r.workflows[0].detail.contains("Linear estimates including zero"))
    #expect(r.workflows[1].detail.contains("T-shirt estimates (extended)"))
    #expect(r.importedWorkflowLine == "14 statuses across 2 new teams")
    var plan = ImportPlan(source: .linear)
    plan.received(r)
    #expect(plan.confirmLines(teamName: "").contains("14 statuses across 2 new teams"))
    plan.teamId = "existing"
    let mixed = plan.confirmLines(teamName: "Core")
    #expect(mixed.contains("5 statuses across 1 new team"))
    #expect(mixed.contains("Keep the existing workflow in Core"))
    let old = try JSONDecoder().decode(ImportReview.self, from: Data(linearReview.utf8))
    #expect(old.workflows.isEmpty && old.importedWorkflowLine == nil)
}

@Test func privateLinearDestinationsKeepTheirBoundaryWhenRenamed() throws {
    let picker = try JSONDecoder().decode([ImportPlan.LinearTeam].self, from: Data(#"[{"id":"1","name":"Platform","key":"PLT","visibility":"private"},{"id":"2","name":"Web","key":"WEB","visibility":"restricted"}]"#.utf8))
    #expect(picker.compactMap(\.accessLabel) == ["Private", "Restricted"])
    let payload = linearReview.replacingOccurrences(of: #""counts":{"#, with: #""workflows":[{"key":"PLT","visibility":"private","member_count":2,"statuses":9,"triage":true,"priority_required":true,"extended":false,"allow_zero":true},{"key":"WEB","visibility":"restricted","member_count":1,"statuses":5,"triage":false,"priority_required":false,"extended":true,"allow_zero":false}],"counts":{"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    var plan = ImportPlan(source: .linear)
    plan.received(review)
    plan.suggestLinearDestinations(usedKeys: [])
    #expect(plan.requiresPrivateTeam)
    #expect(review.workflows.map(\.memberCount) == [2, 1])
    plan.newTeamName = "Engineering"
    plan.extraDestinations["WEB"]?.name = "Client"
    let lines = plan.confirmLines(teamName: "")
    #expect(lines.contains("Create Engineering as a private team"))
    #expect(lines.contains("Create Client as a private team"))
    plan.teamId = "existing"
    #expect(plan.confirmLines(teamName: "Core").contains("Keep the current members of the private team Core"))
}

@Test func linearHierarchyTracksRenamedAndExistingDestinations() throws {
    let payload = linearReview.replacingOccurrences(of: #""counts":{"#, with: #""workflows":[{"key":"WEB","parent_key":"PLT","visibility":"restricted","inherit_workflow":true,"inherit_estimates":true,"statuses":9,"triage":true,"priority_required":true,"extended":false,"allow_zero":true}],"counts":{"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    var plan = ImportPlan(source: .linear)
    plan.received(review)
    plan.newTeamName = "Engineering"
    plan.newTeamKey = "eng"
    plan.extraDestinations["WEB"]?.name = "Client"
    let child = try #require(review.workflows.first)
    #expect(plan.linksParent(child))
    let line = try #require(plan.hierarchyLine(child))
    #expect(line.contains("Engineering (ENG)") && line.contains("statuses") && line.contains("estimates"))
    #expect(plan.confirmLines(teamName: "").contains("Parent team members can find and join Client"))
    plan.teamId = "existing"
    #expect(!plan.linksParent(child))
    #expect(plan.hierarchyLine(child)?.hasPrefix("Separate team") == true)
    #expect(plan.confirmLines(teamName: "Core").contains("Create Client as a private team"))
}

@Test func linearBoardPreviewDistinguishesCandidatesFromImportedBoards() throws {
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""counts":{"shared_boards":2,"views":4,"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"shared_boards":["board-id"],"views":3,"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    var plan = ImportPlan(source: .linear)
    plan.received(review)
    let note = try #require(review.boardNote)
    #expect(note.hasPrefix("2 shared boards") && plan.confirmLines(teamName: "").contains(note))
    #expect(review.importedBoardIDs == ["board-id"])
    let older = try JSONDecoder().decode(ImportReview.self, from: Data(linearReview.utf8))
    #expect(older.boardNote == nil && older.importedBoardIDs.isEmpty)
}

@Test func linearSavedDisplayUsesNativeDefaultsAndPreservesExplicitFalse() throws {
    let raw = #"{"layout":"board","grouping":"priority","subGrouping":"team","ordering":"created","reverse":true,"fields":["identifier","project","estimate"],"completed":"pastWeek","showEmptyGroups":true,"showSubIssues":false}"#
    let display = try #require(ViewJSON.decode(DisplayOptions.self, raw))
    #expect(display.layout == .board && display.grouping == .priority && display.subGrouping == .team)
    #expect(display.ordering == .created && display.reverse && display.completed == .pastWeek)
    #expect(display.fields == [.identifier, .project, .estimate] && display.showEmptyGroups && !display.showSubIssues)
}

@Test func linearProjectViewReviewKeepsBoardShortcutsSeparate() throws {
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""counts":{"project_views":5,"workspace_views":7,"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"project_views":["timeline","project-board"],"shared_boards":["issue-board"],"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    var plan = ImportPlan(source: .linear)
    plan.received(review)
    let note = try #require(review.projectViewNote)
    #expect(note.hasPrefix("Up to 5 shared project views") && plan.confirmLines(teamName: "").contains(note))
    #expect(review.importedProjectViewIDs == ["timeline", "project-board"])
    #expect(review.importedBoardIDs == ["issue-board"])
    let old = try JSONDecoder().decode(ImportReview.self, from: Data(linearReview.utf8))
    #expect(old.projectViewNote == nil && old.importedProjectViewIDs.isEmpty)
}

@Test func linearPrivateProjectViewsRequireAllTeamsAndTheirOwnConsent() throws {
    var plan = ImportPlan(source: .linear)
    plan.values = ["token":"source", "team":"PLT", "private_views":"on"]
    #expect(!plan.includesAllLinearTeams)
    #expect(try plan.connectionBody().get()["private_project_views"] == nil)
    plan.values["team"] = " ALL "
    #expect(plan.includesAllLinearTeams)
    #expect(try plan.connectionBody().get()["private_project_views"] == nil)
    plan.values["private_project_views"] = "on"
    #expect(try plan.connectionBody().get()["private_project_views"] == .bool(true))
    plan.values["team"] = "WEB"
    #expect(try plan.connectionBody().get()["private_project_views"] == nil)
    plan.values["private_views"] = nil
    plan.loadedLinearTeams([.init(id: "p", name: "Platform", key: "PLT"), .init(id: "w", name: "Web", key: "WEB")])
    plan.selectAllTeams(true)
    plan.values["private_project_views"] = "on"
    let projectOnly = try plan.connectionBody().get()
    #expect(projectOnly["private_project_views"] == .bool(true) && projectOnly["private_views"] == nil)
    plan.selectTeam("p", selected: false)
    #expect(!plan.includesAllLinearTeams)
    plan.selectAllTeams(true)
    #expect(try plan.connectionBody().get()["private_project_views"] == nil)
    plan.values["private_project_views"] = "on"
    plan.values["token"] = "another"
    #expect(plan.values["private_project_views"] == nil)
}

@Test func privateProjectCountsNeverOfferSharedShortcuts() throws {
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""counts":{"private_views":5,"private_project_views":2,"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"views":1,"private_views":1,"pending_private_views":2,"skipped_private_views":2,"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    let note = try #require(review.privateViewNote)
    #expect(note.contains("5 private views, including 2 project views"))
    #expect(review.projectViewNote == nil && review.importedViewsLine == nil)
    #expect(review.importedProjectViewIDs.isEmpty && review.importedBoardIDs.isEmpty)
    #expect(review.privateViewOutcome == "Private views · 1 imported, 2 awaiting sign-up, 2 skipped")
}

@Test func privateTeamProjectViewsFollowSelectedTeamsWithoutEnablingWorkspaceOrIssueViews() throws {
    var plan = ImportPlan(source: .linear)
    plan.values = ["token": "fixture", "team": "WEB"]
    #expect(try plan.connectionBody().get()["private_team_project_views"] == nil)
    plan.values["private_team_project_views"] = "on"
    let typed = try plan.connectionBody().get()
    #expect(typed["private_team_project_views"] == .bool(true))
    #expect(typed["private_project_views"] == nil && typed["private_views"] == nil)
    let teams: [ImportPlan.LinearTeam] = [.init(id: "p", name: "Platform", key: "PLT"), .init(id: "w", name: "Web", key: "WEB")]
    plan.loadedLinearTeams(teams)
    plan.selectTeam("w", selected: true)
    let single = try plan.connectionBody().get()
    #expect(single["team_ids"] == ["w"] && single["private_team_project_views"] == .bool(true))
    #expect(single["private_project_views"] == nil && single["private_views"] == nil)
    plan.selectAllTeams(true)
    #expect(try plan.connectionBody().get()["private_project_views"] == nil)
    plan.values["private_project_views"] = "on"
    plan.loadedLinearTeams(teams + [.init(id: "a", name: "Apps", key: "APP")])
    plan.selectAllTeams(true)
    let reloaded = try plan.connectionBody().get()
    #expect(reloaded["private_team_project_views"] == .bool(true) && reloaded["private_project_views"] == nil)
    plan.values["token"] = "new"
    #expect(plan.values["private_team_project_views"] == nil)
}

@Test func sharedInitiativeViewsExplainWorkspaceScopeAndOnlyLinkImportedIDs() throws {
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""counts":{"initiative_views":4,"workspace_views":6,"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"initiative_views":["goals","progress"],"project_views":["schedule"],"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    var plan = ImportPlan(source: .linear)
    plan.received(review)
    let note = try #require(review.initiativeViewNote)
    #expect(note.contains("4 shared initiative views") && note.contains("existing and future"))
    #expect(plan.confirmLines(teamName: "").contains(note))
    #expect(review.workspaceViewNote?.contains("2 shared workspace views") == true)
    #expect(review.importedInitiativeViewIDs == ["goals", "progress"])
    #expect(review.importedProjectViewIDs == ["schedule"])
    let older = try JSONDecoder().decode(ImportReview.self, from: Data(linearReview.utf8))
    #expect(older.initiativeViewNote == nil && older.importedInitiativeViewIDs.isEmpty)
}

@Test func personalInitiativeViewsRequireFreshConsentForAllTeams() throws {
    var plan = ImportPlan(source: .linear)
    plan.values = ["team":"all", "token":"source"]
    let key = "private_initiative_views"
    #expect(try plan.connectionBody().get()[key] == nil)
    plan.values[key] = "on"
    let body = try plan.connectionBody().get()
    #expect(body[key] == .bool(true))
    #expect(body["private_views"] == nil && body["private_project_views"] == nil && body["private_team_project_views"] == nil)
    plan.values["team"] = "PLT"
    plan.values["team"] = "all"
    #expect(try plan.connectionBody().get()[key] == nil)
    plan.loadedLinearTeams([.init(id: "p", name: "Platform", key: "PLT"), .init(id: "w", name: "Web", key: "WEB")])
    plan.selectAllTeams(true)
    plan.values[key] = "on"
    #expect(try plan.connectionBody().get()[key] == .bool(true))
    plan.selectTeam("p", selected: false)
    plan.selectAllTeams(true)
    #expect(try plan.connectionBody().get()[key] == nil)
    plan.values[key] = "on"
    plan.values["token"] = "another"
    #expect(plan.values[key] == nil)
}

@Test func personalInitiativeImportReportsCountsWithoutSharedShortcuts() throws {
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""counts":{"private_views":6,"private_project_views":1,"private_initiative_views":5,"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"pending_private_views":3,"skipped_private_views":2,"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    let note = try #require(review.privateViewNote)
    #expect(note.contains("6 private views, including 1 project view and 5 initiative views"))
    #expect(review.initiativeViewNote == nil && review.importedInitiativeViewIDs.isEmpty)
    #expect(review.privateViewOutcome == "Private views · 3 awaiting sign-up, 2 skipped")
}

@Test func linearCyclePreviewReflectsDestinationAndOnlyLinksScheduledTeams() throws {
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""workflows":[{"key":"PLT","statuses":9,"triage":true,"priority_required":true,"extended":false,"allow_zero":true,"schedule":{"enabled":true,"timezone":"Europe/Zurich","weekday":1,"duration":3,"cooldown":1,"upcoming":2,"started":true,"completed":true}}],"counts":{"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"scheduled_teams":["newTeam"],"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    let detail = try #require(review.workflows.first?.schedule?.detail)
    #expect(detail.contains("3 weeks"))
    #expect(detail.contains("1-week cooldown · 2 upcoming · Europe/Zurich"))
    #expect(detail.contains("Auto-add started and completed issues"))
    #expect(review.scheduledTeamIDs == ["newTeam"])
    var plan = ImportPlan(source: .linear)
    plan.received(review)
    #expect(plan.confirmLines(teamName: "").contains("Resume cycle scheduling for 1 new team"))
    plan.teamId = "core"
    let lines = plan.confirmLines(teamName: "Core")
    #expect(lines.contains("Keep the existing cycle schedule in Core"))
    #expect(!lines.contains(where: { $0.hasPrefix("Resume cycle") }))
    let inactive = payload.replacingOccurrences(of: #""enabled":true"#, with: #""enabled":false"#)
    let off = try JSONDecoder().decode(ImportReview.self, from: Data(inactive.utf8))
    #expect(off.workflows.first?.schedule?.detail == "Cycles off · Europe/Zurich")
}

@Test func linearSharedTabsRequireExplicitCompatibleChoicesAndResetOnDestinationChange() throws {
    var plan = ImportPlan(source: .linear)
    plan.values = ["team": "all", "token": "fixture"]
    #expect(try plan.source.connectBody(plan.values).get()["shared_tabs"] == nil)
    plan.values["shared_tabs"] = "on"
    #expect(try plan.source.connectBody(plan.values).get()["shared_tabs"] == .bool(true))
    let payload = linearReview
        .replacingOccurrences(of: #""counts":{"#, with: #""tab_review":{"tabs":[{"id":"a","name":"Fixes","kind":"issues","board":false},{"id":"b","name":"Queue","kind":"team","team":"WEB","board":true},{"id":"c","name":"Launches","kind":"projects","board":false}],"pages":[{"id":"project:p","kind":"issues","name":"API"},{"id":"projects","kind":"projects","name":"Workspace projects"}]},"counts":{"#)
        .replacingOccurrences(of: #""summary":{"#, with: #""summary":{"views":2,"shared_tabs":["tab1"],"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    #expect(review.importedTabIDs == ["tab1"])
    #expect(review.importedViewsLine == "1 view")
    plan.received(review)
    plan.extraDestinations["WEB"]?.name = "Client"
    func place(_ id: String, on page: String?) -> Bool { plan.placeTab(id, on: page) }
    #expect(!place("unknown", on: "team"))
    #expect(!place("a", on: "projects"))
    #expect(!place("b", on: "project:p"))
    #expect(!place("c", on: "project:p"))
    #expect(plan.runBody()["tab_targets"] == nil)
    #expect(place("a", on: "project:p"))
    #expect(place("b", on: "team"))
    #expect(place("c", on: "projects"))
    plan.received(review)
    #expect(plan.confirmLines(teamName: "Core").contains("Share “Queue” on Client issues"))
    #expect(plan.confirmLines(teamName: "Core").contains("Share “Fixes” on API"))
    #expect(place("c", on: nil))
    #expect(plan.runBody()["tab_targets"] == ["a": "project:p", "b": "team"])
    plan.step = .review
    plan.back()
    #expect(plan.tabTargets.isEmpty)
    #expect(place("a", on: "project:p"))
    let next = payload.replacingOccurrences(of: "imp2", with: "imp3")
    plan.received(try JSONDecoder().decode(ImportReview.self, from: Data(next.utf8)))
    #expect(plan.tabTargets.isEmpty)
}

@Test func linearTeamProjectsPinOnlyOnTheRenamedTeamsProjectsPage() throws {
    let payload = linearReview.replacingOccurrences(of: #""counts":{"#, with: #""tab_review":{"tabs":[{"id":"a","name":"Plans","kind":"team_projects","team":"WEB","board":true}],"pages":[]},"counts":{"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    var plan = ImportPlan(source: .linear)
    plan.received(review)
    plan.extraDestinations["WEB"]?.name = "Client"
    let accepted = ["projects", "team", "initiative:i", "team_projects"].map { plan.placeTab("a", on: $0) }
    #expect(accepted == [false, false, false, true])
    #expect(plan.runBody()["tab_targets"] == ["a": "team_projects"])
    #expect(plan.confirmLines(teamName: "Platform").contains("Share “Plans” on Client projects"))
    plan.placeTab("a", on: nil)
    #expect(plan.runBody()["tab_targets"] == nil)
}

@Test func personalTeamTabImportIsIndependentAndClearedWhenSourceChanges() throws {
    var plan = ImportPlan(source: .linear)
    plan.values = ["token": "fixture", "team": "WEB"]
    #expect(try plan.connectionBody().get()["private_team_tabs"] == nil)
    plan.values["private_team_tabs"] = "on"
    let body = try plan.connectionBody().get()
    #expect(body["private_team_tabs"] == .bool(true))
    #expect(body["shared_tabs"] == nil && body["private_views"] == nil && body["private_team_project_views"] == nil)
    plan.values["token"] = "new"
    #expect(plan.values["private_team_tabs"] == nil)
    let payload = linearReview.replacingOccurrences(of: #""counts":{"#, with: #""counts":{"private_views":3,"private_team_tabs":3,"#)
    let review = try JSONDecoder().decode(ImportReview.self, from: Data(payload.utf8))
    #expect(review.privateViewNote?.contains("3 personal team tabs") == true)
}
