import Foundation
import Testing
@testable import TangentKit

// GIT-35 to GIT-38: what Settings › Integrations › GitHub Issues reads from
// `GET /api/github/issue-sync` and the issue banner from `GET /api/github/issue-sync/issues/{id}`
// (shapes from server/src/github_issues.rs `overview_json` and `item_json`).

@Test func gitHubIssueSyncDecodesMappingsAndRepos() throws {
    let served = """
    {"may_manage": true, "account_linked": false,
     "mappings": [{"id": "m1", "host": "github.com", "repo": "tangent-dev/tangent", "team_id": "t1", "team_key": "TNG", "team_name": "Tangent",
                   "direction": "two_way", "created_at": "2026-12-10T09:00:00.000Z", "synced": 3, "errors": 1},
                  {"id": "m2", "host": "acme.ghe.com", "repo": "acme/web", "team_id": "t1", "team_key": "TNG", "team_name": "Tangent",
                   "direction": "one_way", "synced": 1, "errors": 0}],
     "repos": [{"host": "github.com", "repo": "tangent-dev/tangent", "private": false},
               {"host": "github.com", "repo": "tangent-dev/ops", "private": true},
               {"host": "acme.ghe.com", "repo": "acme/web", "private": false}]}
    """
    let s = try GitHubIssueSync.decode(Data(served.utf8))
    #expect(s.mayManage && !s.accountLinked && s.mappings.count == 2 && s.repos.count == 3)
    #expect(s.mappings[0].detail == "Two-way with Tangent · 3 issues synced · 1 with an error")
    #expect(s.mappings[1].detail == "acme.ghe.com · One-way with Tangent · 1 issue synced")
    #expect(s.unmappedRepos == [GitHubSyncRepo(repo: "tangent-dev/ops", isPrivate: true)])
    // One two-way repository per team; the two-way link itself may stay two-way when edited.
    #expect(s.twoWay(team: "t1")?.id == "m1")
    #expect(!s.allows("two_way", team: "t1"))
    #expect(s.allows("two_way", team: "t1", except: "m1"))
    #expect(s.allows("one_way", team: "t1") && s.allows("two_way", team: "t2"))
}

@Test func gitHubIssueSyncBannerLines() throws {
    let synced = try GitHubIssueSyncStatus.decode(Data("""
    {"linked": true, "host": "github.com", "repo": "tangent-dev/tangent", "number": 41, "url": "https://github.com/tangent-dev/tangent/issues/41",
     "state": "synced", "error": null, "direction": "one_way", "account_linked": true}
    """.utf8))
    #expect(synced.title == "Synced with tangent-dev/tangent#41 on GitHub" && !synced.isError)
    #expect(synced.detail?.contains("Remove the GitHub link to stop syncing") == true)
    var noAccount = synced
    noAccount.accountLinked = false
    #expect(noAccount.detail?.hasPrefix("Connect your GitHub account") == true)
    let failing = try GitHubIssueSyncStatus.decode(Data("""
    {"linked": true, "repo": "tangent-dev/tangent", "number": 41, "state": "error", "error": "GitHub refused the last change: Validation Failed", "account_linked": true}
    """.utf8))
    #expect(failing.isError && failing.title == "GitHub sync stopped for tangent-dev/tangent#41")
    #expect(failing.detail == "GitHub refused the last change: Validation Failed")
    let creating = try GitHubIssueSyncStatus.decode(Data(#"{"linked": true, "repo": "tangent-dev/web", "number": null, "state": "creating"}"#.utf8))
    #expect(creating.title == "Creating this issue in tangent-dev/web…")
    let none = try GitHubIssueSyncStatus.decode(Data(#"{"linked": false, "account_linked": true}"#.utf8))
    #expect(!none.linked && none.title.isEmpty)
}
