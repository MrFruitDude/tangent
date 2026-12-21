import Foundation
import Testing
@testable import TangentKit

@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"]],
        "teams": [[
            "id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 2,
            "github_pr_states": [
                "open": "s-prog", "merged": nil,
                "branches": [["pattern": "staging", "states": ["merged": "s-review"]], ["pattern": "release/.*", "states": ["open": nil]]],
            ],
        ]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "s-review", "team_id": "t1", "name": "In Review", "type": "started", "position": 4],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
        ],
        "issues": [["id": "i1", "team_id": "t1", "number": 1, "title": "Sync", "state_id": "s-todo", "label_ids": []]],
        "attachments": [
            ["id": "a1", "issue_id": "i1", "kind": "pull_request", "url": "https://github.com/o/r/pull/7", "title": "Speed up sync",
             "metadata": [
                "state": "changes_requested", "link": "contributes", "base": "staging", "checks": "success", "merged_by_queue": false,
                "reviewers": [
                    ["login": "sam", "avatar_url": "https://avatars.example.com/u/1", "team": false, "state": "approved"],
                    ["login": "lee", "team": false, "state": "changes_requested"],
                    ["login": "core", "team": true, "state": "requested"],
                ],
                "previews": [
                    ["label": "Preview", "url": "https://x.vercel.app", "provider": "vercel", "seen_at": "2026-12-01T00:00:00.000Z"],
                    ["label": "Storybook Preview", "url": "https://sb.example.com", "provider": "custom", "seen_at": "2026-10-01T00:00:00.000Z"],
                ],
             ]],
            ["id": "a2", "issue_id": "i1", "kind": "pull_request", "url": "https://github.com/o/r/pull/8", "title": "Search", "metadata": ["state": "open", "link": "suggested"]],
            ["id": "a3", "issue_id": "i1", "kind": "pull_request", "url": "https://github.com/o/r/pull/9", "title": "Old", "metadata": ["state": "open", "link": "dismissed"]],
            ["id": "a4", "issue_id": "i1", "kind": "commit", "url": "https://github.com/o/r/commit/abcdef123", "title": "Fixes TNG-1", "metadata": ["sha": "abcdef1234567", "link": "closes"]],
        ],
    ], seq: 10)
    return ws
}

@Test @MainActor func pullRequestMetadataReadsReviewersPreviewsAndLinks() throws {
    let ws = try fixture()
    let a = try #require(ws.attachments["a1"])
    #expect(a.prLink == .contributes)
    #expect(a.prLink?.phrase == "contributes to this issue")
    #expect(a.reviewers.map { "\($0.login):\($0.state.rawValue):\($0.isTeam)" } == ["sam:approved:false", "lee:changes_requested:false", "core:requested:true"])
    #expect(a.reviewers[0].avatarURL?.absoluteString == "https://avatars.example.com/u/1")
    #expect(a.reviewers[1].stateTitle == "Changes requested")
    // The Storybook preview went idle on Oct 1: 30 days later it is gone.
    let now = Dates.parse("2026-12-08T00:00:00.000Z")!
    #expect(a.previews(at: now).map(\.label) == ["Preview"])
    #expect(a.previews(at: Dates.parse("2026-10-15T00:00:00.000Z")!).count == 2)
    #expect(a.previews(at: now).first?.providerName == "Vercel")
    #expect(a.checks == "success")
    #expect(a.targetBranch == "staging")
    let c = try #require(ws.attachments["a4"], "commit attachments parse")
    #expect(c.kind == .commit)
    #expect(c.shortSha == "abcdef1")
    // Dismissed suggestions are not shown.
    #expect(ws.visibleAttachments(for: "i1").map(\.id) == ws.attachments(for: "i1").map(\.id).filter { $0 != "a3" })
}

@Test @MainActor func suggestionsAreAcceptedOrDismissed() throws {
    let ws = try fixture()
    #expect(ws.attachments["a2"]?.isSuggestion == true)
    ws.acceptSuggestion("a2")
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "attachments" && m.id == "a2")
    #expect(m.data["metadata"]?.object?["link"] == .string("mentions"))
    #expect(m.data["metadata"]?.object?["state"] == .string("open"), "the rest of the metadata is kept")
    ws.dismissSuggestion("a2")
    #expect(ws.store.outbox().last?.data["metadata"]?.object?["link"] == .string("dismissed"))
}

@Test @MainActor func branchRulesParseEditAndSurviveStageEdits() throws {
    let ws = try fixture()
    let team = try #require(ws.teams["t1"])
    #expect(team.githubPRStates.keys.sorted() == ["merged", "open"], "branches is not a stage")
    #expect(team.prBranchRules == [PRBranchRule(pattern: "staging", states: ["merged": "s-review"]), PRBranchRule(pattern: "release/.*", states: ["open": String?.none])])
    #expect(team.prBranchRules[1].matches("release/1.4"))
    #expect(!team.prBranchRules[0].matches("staging-2"))
    #expect(!PRBranchRule(pattern: "(").isValid)

    // Changing a team-wide stage keeps the branch rules.
    ws.setPRRule(team: "t1", stage: "review_requested", stateId: "s-review")
    var rules = try #require(ws.store.outbox().last?.data["github_pr_states"]?.object)
    #expect(rules["review_requested"] == .string("s-review"))
    #expect(rules["branches"]?.array?.count == 2)

    // Add a rule, change a stage of it, then remove it.
    ws.setPRBranchRule(team: "t1", pattern: "qa/.*", stage: "merged", stateId: "s-review")
    rules = try #require(ws.store.outbox().last?.data["github_pr_states"]?.object)
    #expect(rules["branches"]?.array?.count == 3)
    #expect(ws.teams["t1"]?.prBranchRules.last == PRBranchRule(pattern: "qa/.*", states: ["merged": "s-review"]))
    ws.setPRBranchRule(team: "t1", pattern: "qa/.*", stage: "open", stateId: nil)
    #expect(ws.teams["t1"]?.prBranchRules.last?.states["open"] == .some(String?.none))
    ws.removePRBranchRule(team: "t1", pattern: "qa/.*")
    #expect(ws.teams["t1"]?.prBranchRules.count == 2)

    // Deleting a status a branch rule uses moves the rule to the new status.
    ws.deleteState("s-review", moveTo: "s-prog")
    let all: [[String: JSON]] = ws.store.outbox().compactMap { $0.data["github_pr_states"]?.object }
    rules = try #require(all.last)
    let staging = rules["branches"]?.array?.first?.object?["states"]?.object
    #expect(staging?["merged"] == .string("s-prog"))
}

@Test func codeHostSettingsRoundTrip() throws {
    let raw = #"{"auto_link":true,"auto_create_team_id":"t1","automation_repos":["o/r"],"merge_label":"queue:merged","editable":true}"#
    let s = try JSONDecoder().decode(CodeHostSettings.self, from: Data(raw.utf8))
    #expect(s == CodeHostSettings(autoLink: true, autoCreateTeamId: "t1", automationRepos: ["o/r"], mergeLabel: "queue:merged", editable: true))
    #expect(CodeHostSettings.repos(from: "o/r, a/b\nbad *") == ["o/r", "a/b", "*"])
    #expect((CodeHostSettings().body["auto_create_team_id"] as? NSNull) != nil)
}
