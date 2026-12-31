import Foundation
import Testing
@testable import TangentKit

/// A review as the server sends it (`server/src/imports/mod.rs` `review`).
private let reviewJSON = """
{"id":"imp1","source":"jira","source_name":"Jira","scope":"jira:https://acme.atlassian.net/ENG","status":"review","created_at":"2026-12-01T12:00:00.000Z",
 "suggested_team":{"name":"Engineering","key":"eng"},"team_id":null,"team":null,"created_team":false,
 "counts":{"issues":4,"open":2,"closed":2,"stale":1,"projects":1,"people":3,"already_imported":0},
 "people":[{"id":"a","name":"Ada Admin","email":"ada@example.com","issues":3,"suggestion":{"action":"member","user_id":"u-ada"}},
           {"id":"b","name":"Bob Builder","email":"bob@example.com","issues":2,"suggestion":{"action":"invite","email":"bob@example.com"}},
           {"id":"c","name":"Carl","email":null,"issues":1,"suggestion":{"action":"skip"}}],
 "issues":[{"id":"1","key":"ENG-1","title":"Open","state":"To Do","state_type":"unstarted","closed":false,"stale":false,"archived":false,"already_imported":false},
           {"id":"2","key":"ENG-2","title":"Stale","state":"Backlog","state_type":"backlog","closed":false,"stale":true,"archived":false,"already_imported":false},
           {"id":"3","key":"ENG-3","title":"Done","state":"Done","state_type":"completed","closed":true,"stale":false,"archived":false,"already_imported":false},
           {"id":"4","key":"ENG-4","title":"Was here","state":"Done","state_type":"completed","closed":true,"stale":false,"archived":true,"already_imported":true}],
 "warnings":["Attachments arrive as links"],"summary":null,"can_undo":false,"undo_until":null,"undone_at":null}
"""

private func review() throws -> ImportReview {
    try JSONDecoder().decode(ImportReview.self, from: Data(reviewJSON.utf8))
}

@Test func importSourcesAskForTheirConnectionDetails() {
    #expect(ImportSource.allCases.map(\.rawValue) == ["jira", "jira_csv", "github", "asana", "shortcut", "linear", "csv"])
    if case .failure(let m) = ImportSource.jira.connectBody(["site": "acme.atlassian.net"]) { #expect(m.message == "Enter the atlassian email.") } else { Issue.record("needs email") }
    let ok = ImportSource.jira.connectBody(["site": "https://acme.atlassian.net", "email": "a@b.c", "token": "t", "project": "ENG", "jql": "  "])
    #expect((try? ok.get()) == ["source": "jira", "site": "https://acme.atlassian.net", "email": "a@b.c", "token": "t", "project": "ENG"], "a blank optional JQL is left out")
    let gh = try? ImportSource.github.connectBody(["repos": "acme/api, acme/web"]).get()
    #expect(gh?["repos"] == ["acme/api", "acme/web"])
    if case .failure(let m) = ImportSource.csv.connectBody([:]) { #expect(m.message == "Choose the CSV file.") } else { Issue.record("needs a file") }
    #expect((try? ImportSource.csv.connectBody([:], file: "Title\nA", filename: "a.csv").get())?["csv"] == "Title\nA")
}

@Test func linearSavedRevisionsAreOptionalAndValidatedBeforeConnecting() throws {
    let values = ["token": "test", "team": "APP"]
    let plain = try ImportSource.linear.connectBody(values).get()
    #expect(plain["revision_bodies"] == nil)
    let archive = ##"{"draft":"# First","final":{"type":"doc","content":[]}}"##
    let attached = try ImportSource.linear.connectBody(values, file: archive, filename: "versions.json").get()
    #expect(attached["revision_bodies"] == .string(archive))
    #expect(attached["csv"] == nil && attached["filename"] == nil)
    for invalid in ["", "[]", "{}", #"{"":"draft"}"#, #"{"rev":null}"#, #"{"rev":{"type":"doc"}}"#] {
        #expect(throws: ImportSource.Problem.self) { try ImportSource.linear.connectBody(values, file: invalid).get() }
    }
}

@Test func reviewTakesSuggestedTeamAndMappingAndLeavesOutWhatIsThere() throws {
    var plan = ImportPlan(source: .jira)
    plan.received(try review())
    #expect(plan.newTeamName == "Engineering" && plan.newTeamKey == "ENG")
    #expect(plan.mapping["a"] == ImportReview.Mapping(action: "member", userId: "u-ada"))
    #expect(plan.mapping["b"]?.action == "invite" && plan.mapping["c"] == .skip)
    #expect(plan.chosen.map(\.id) == ["1", "2", "3"], "already imported issues are skipped")
    #expect(plan.review?.warnings == ["Attachments arrive as links"])
}

@Test func scopeOpenOnlyStaleAndClosedArchive() throws {
    var plan = ImportPlan(source: .jira)
    plan.received(try review())
    plan.include = .open
    #expect(plan.chosen.map(\.id) == ["1", "2"])
    plan.stale = .skip
    #expect(plan.chosen.map(\.id) == ["1"])
    plan.include = .all; plan.stale = .archive
    let stale = plan.review!.issues[1], done = plan.review!.issues[2]
    #expect(plan.archives(stale) && !plan.archives(done))
    plan.archiveClosed = true
    #expect(plan.archives(done))
    plan.excluded.insert("3")
    #expect(plan.chosen.map(\.id) == ["1", "2"])
}

@Test func wizardStepsAndTheirBlockers() throws {
    var plan = ImportPlan(source: .jira)
    plan.received(try review())
    #expect(ImportPlan.Step.allCases.map(\.title) == ["Connect", "Team", "Review", "Issues", "People", "Confirm", "Done"])
    plan.next()
    #expect(plan.step == .team)
    #expect(plan.blocker(teamKeys: ["ENG"]) == "Another team uses ENG.")
    plan.newTeamKey = "TOOLONGKEY"
    #expect(plan.blocker() == "A team key is 1-7 letters or digits.")
    plan.teamId = "t1"
    #expect(plan.blocker() == nil)
    plan.next(); plan.next()
    #expect(plan.step == .issues)
    plan.excluded = ["1", "2", "3"]
    #expect(plan.blocker() == "Choose at least one issue.")
    plan.excluded = []
    plan.next()
    plan.mapping["c"] = ImportReview.Mapping(action: "invite", email: "")
    #expect(plan.blocker() == "Enter an email for Carl.")
    plan.back()
    #expect(plan.step == .issues)
}

@Test func runBodyCarriesEveryChoice() throws {
    var plan = ImportPlan(source: .jira)
    plan.received(try review())
    plan.include = .open; plan.stale = .archive; plan.keepNumbers = true; plan.migrationLabel = false
    plan.mapping["c"] = ImportReview.Mapping(action: "member", userId: "u-cleo")
    let body = plan.runBody()
    #expect(body["new_team"] == ["name": "Engineering", "key": "ENG"])
    #expect(body["include"] == "open" && body["stale"] == "archive" && body["closed"] == "keep")
    #expect(body["keep_numbers"] == true && body["migration_label"] == false)
    #expect(body["issue_ids"] == ["1", "2"])
    #expect(body["users"]?.object?["c"] == ["action": "member", "user_id": "u-cleo"])
    #expect(body["users"]?.object?["b"] == ["action": "invite", "email": "bob@example.com"])
    plan.teamId = "t1"
    #expect(plan.runBody()["team_id"] == "t1" && plan.runBody()["new_team"] == nil)
    #expect(plan.canKeepNumbers(emptyTeam: false) == false && plan.canKeepNumbers(emptyTeam: true))
    #expect(ImportPlan(source: .asana).canKeepNumbers(emptyTeam: true) == false, "Asana has no numbers")
    let lines = plan.confirmLines(teamName: "Core")
    #expect(lines.first == "2 issues into Core")
    #expect(lines.contains("1 straight to the archive"))
    #expect(lines.contains("2 matched to members, 0 kept as outside authors"))
    #expect(ImportPlan.invitationLine(plan.invitations.count) == "Up to 1 person will be invited by email", "invitations have their own line and switch")
    #expect(lines.contains("Source numbers kept"))
}

@Test func githubReposArePickedFromTheInstalledApp() {
    var plan = ImportPlan(source: .github)
    plan.toggleRepo("acme/api")
    plan.toggleRepo("acme/web")
    #expect(plan.repos == ["acme/api", "acme/web"])
    plan.toggleRepo("ACME/api")
    #expect(plan.values["repos"] == "acme/web")
    #expect((try? plan.source.connectBody(plan.values).get())?["repos"] == ["acme/web"])
}

@Test func finishedImportReadsItsSummaryAndUndoWindow() throws {
    let done = """
    {"id":"imp1","source":"csv","source_name":"CSV","status":"done","created_at":"2026-12-01T12:00:00.000Z","suggested_team":{},"team_id":"t","team":{"key":"OPS","name":"Ops"},
     "created_team":true,"counts":{"issues":3},"people":[],"issues":[],"warnings":[],"summary":{"issues":3,"archived":1,"invited":["e@x.y"]},
     "can_undo":true,"undo_until":"2026-12-08T12:00:00.000Z","undone_at":null}
    """
    let r = try JSONDecoder().decode(ImportReview.self, from: Data(done.utf8))
    #expect(r.summaryCount("issues") == 3 && r.summaryCount("archived") == 1)
    #expect(r.canUndo && r.undoUntil == "2026-12-08T12:00:00.000Z")
    #expect(r.team?.key == "OPS")
}

@Test func templateCountsDistinguishPreviewFromImportedRows() throws {
    let data = """
    {"id":"imp","source":"linear","status":"done","counts":{"templates":6},
     "more_teams":[{"name":"Web","key":"WEB","issues":1,"templates":1},{"name":"Old","key":"OLD","issues":2}],
     "summary":{"issues":4,"templates":5}}
    """
    let report = try JSONDecoder().decode(ImportReview.self, from: Data(data.utf8))
    #expect(report.moreTeams[1].templates == 0)
    #expect(report.teamsLine?.contains("Web (WEB): 1 issue, 1 template") == true)
    #expect(report.resultParts == ["4 issues", "5 templates"])
    var plan = ImportPlan(source: .linear)
    plan.received(report)
    #expect(plan.confirmLines(teamName: "Platform").contains("Up to 6 team templates with matching presets"))
}

// MARK: What stays behind, invitations and importing again

private func linearReview(status: String = "review", coverage: String, moreTeams: String = "[]", issues: String = "[]") throws -> ImportReview {
    try JSONDecoder().decode(ImportReview.self, from: Data("""
    {"id":"imp2","source":"linear","source_name":"Linear","status":"\(status)","created_at":"2026-12-01T12:00:00.000Z","suggested_team":{"name":"Operations","key":"OPS"},
     "more_teams":\(moreTeams),"counts":{},"coverage":\(coverage),"issues":\(issues),
     "people":[{"id":"a","name":"Ada","email":"ada@example.com","issues":3,"suggestion":{"action":"member","user_id":"u-ada"}},
               {"id":"b","name":"Bob","email":"bob@example.com","issues":2,"suggestion":{"action":"invite","email":"bob@example.com"}},
               {"id":"b2","name":"Bob B","email":"Bob@example.com","issues":2,"suggestion":{"action":"invite","email":"Bob@example.com"}},
               {"id":"c","name":"Cleo","email":"cleo@example.com","issues":0,"suggestion":{"action":"invite","email":"cleo@example.com"}}],
     "warnings":[],"summary":null}
    """.utf8))
}

@Test func theReviewSaysWhatStaysInTheSourceAndWhy() throws {
    let r = try linearReview(coverage: #"[{"kind":"documents","found":15,"coming":12,"already":1,"left_out":[{"count":2,"reason":"Personal documents stay private in Linear"}]},{"kind":"labels","found":18,"coming":18,"already":0,"left_out":[]}]"#)
    #expect(r.incomplete.map(\.title) == ["Documents"])
    #expect(r.incomplete[0].share == "13 of 15")
    #expect(r.incomplete[0].leftOut.map(\.count) == [2])
    let done = try linearReview(status: "done", coverage: #"[{"kind":"views","found":4,"imported":4,"already":0,"left_out":[]}]"#)
    #expect(done.coverage[0].new == 4 && done.incomplete.isEmpty)
    #expect(try review().coverage.isEmpty, "other sources and older servers send none")
}

@Test func everyInvitationCanBeSwitchedOffAtOnceAndBackOn() throws {
    var plan = ImportPlan(source: .linear)
    plan.received(try linearReview(coverage: "[]"))
    #expect(plan.invitations == ["bob@example.com", "cleo@example.com"], "one address is one invitation")
    #expect(ImportPlan.invitationLine(2) == "Up to 2 people will be invited by email")
    plan.mapping["c"] = .skip
    plan.inviteNobody()
    #expect(plan.invitations.isEmpty && plan.canInviteAgain)
    #expect(plan.mapping["a"]?.action == "member", "members stay matched")
    let users = plan.runBody()["users"]?.object ?? [:]
    #expect(!users.values.contains { $0.object?["action"] == "invite" }, "nothing asks the server to invite")
    // The step's review arrives again when the team changes. It must not bring them back.
    plan.received(try linearReview(coverage: "[]"))
    #expect(plan.invitations.isEmpty)
    plan.inviteAgain()
    #expect(plan.invitations == ["bob@example.com"] && !plan.canInviteAgain, "a person left out by hand stays out")
}

@Test func importingAgainGoesOnInTheTeamsOfTheFirstImport() throws {
    let teams = #"[{"name":"Research","key":"LAB","issues":2,"earlier_team":{"id":"t-lab","key":"LAB2","name":"Research here"}},{"name":"Web","key":"WEB","issues":1,"earlier_team":null}]"#
    let there = #"[{"id":"1","key":"OPS-1","title":"Was here","state":"Todo","state_type":"unstarted","closed":false,"stale":false,"archived":false,"already_imported":true}]"#
    var plan = ImportPlan(source: .linear)
    plan.received(try linearReview(coverage: #"[{"kind":"issues","found":1,"coming":0,"already":1,"left_out":[]},{"kind":"documents","found":3,"coming":3,"already":0,"left_out":[]}]"#, moreTeams: teams, issues: there))
    plan.suggestLinearDestinations(usedKeys: ["LAB2"])
    plan.teamId = "t-ops"
    #expect(plan.existingDestinations == ["LAB": "t-lab"])
    plan.step = .team
    #expect(plan.blocker(teamKeys: ["LAB2"]) == nil, "an existing team keeps its key")
    #expect(plan.runBody()["more_teams"]?.object?["LAB"] == ["team_id": "t-lab"])
    #expect(plan.runBody()["more_teams"]?.object?["WEB"] == ["new_team": ["name": "Web", "key": "WEB"]])
    // No new issue, but documents: that is worth a run.
    plan.step = .issues
    #expect(plan.chosen.isEmpty && plan.blocker() == nil)
    plan.continueEarlier("LAB", false)
    plan.step = .team
    #expect(plan.existingDestinations.isEmpty)
    #expect(plan.blocker(teamKeys: ["LAB2"]) == "Another team uses LAB2.", "a new team needs a key of its own")
    plan.received(try linearReview(coverage: #"[{"kind":"issues","found":1,"coming":0,"already":1,"left_out":[]}]"#, moreTeams: teams, issues: there))
    plan.step = .issues
    #expect(plan.blocker() == "Choose at least one issue.")
}
