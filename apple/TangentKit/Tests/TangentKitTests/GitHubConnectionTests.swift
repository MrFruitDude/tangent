import Foundation
import Testing
@testable import TangentKit

// Connecting GitHub with the Mac's own sign-in (`GitHubConnection.swift`), what an older server
// answers, and what Reviews makes of the server's new fields.

@Test func theCLIsAccountsAreReadActiveFirst() throws {
    let json = """
    {"hosts":{"github.com":[{"state":"success","active":false,"login":"work-ada"},{"state":"success","active":true,"login":"ada"},{"state":"error","active":false,"login":"old"},
      {"state":"success","active":false,"login":"gho_0123456789012345678901234567890123456789"}],"ghe.acme.com":[{"state":"success","active":true,"login":"corp"}]}}
    """
    #expect(GitHubCLIAccount.parse(status: Data(json.utf8)) == [.init(login: "ada", active: true), .init(login: "work-ada", active: false)])
    #expect(GitHubCLIAccount.parse(status: Data("{\"hosts\":{}}".utf8)) == [])
    #expect(GitHubCLIAccount.parse(status: Data("unknown flag: --json".utf8)) == nil, "an older gh: the caller asks another way")
}

@Test func theCardFollowsWhatTheServerSays() throws {
    func state(_ json: String?, admin: Bool = true) throws -> GitHubConnectionState {
        GitHubConnectionState(identities: try json.map { try JSONDecoder().decode(AccountAPI.Identities.self, from: Data($0.utf8)) }, admin: admin)
    }
    let me = #"{"id":"1","provider":"github","login":"ada","created_at":"2026-12-29T00:00:00.000Z","via":"gh","status":"STATUS"}"#
    let new = #""providers":[{"provider":"github","name":"GitHub","available":false,"token":true}]"#
    #expect(try state(nil).phase == .unknown)
    #expect(try state("{\"identities\":[],\(new)}").phase == .notConnected)
    #expect(try state("{\"identities\":[\(me.replacingOccurrences(of: "STATUS", with: "connected"))],\(new)}").phase == .connected(login: "ada"))
    #expect(try state("{\"identities\":[\(me.replacingOccurrences(of: "STATUS", with: "reconnect"))],\(new)}").phase == .reconnect(login: "ada"))
    // The server in the recording: no such route, no browser sign-in.
    let old = #"{"identities":[],"providers":[{"provider":"github","name":"GitHub","available":false}]}"#
    #expect(try state(old).phase == .serverTooOld)
    #expect(try !state("{\"identities\":[],\(new)}", admin: false).browser, "only an admin can set the browser way up")
}

@Test func anUnknownRouteNeverShowsItsNumber() {
    for status in [400, 401, 403, 404, 405, 413, 429, 500, 502] {
        let f = Membership.Failure.bare(status)
        #expect(!f.message.contains("\(status)") && f.message.hasSuffix("."), "\(status): \(f.message)")
        #expect(f.serverTooOld == [404, 405].contains(status))
    }
}

@Test func aSignInOnlyLeavesOverAnEncryptedConnection() {
    for ok in ["https://tangent.example", "http://127.0.0.1:17889", "http://localhost:1", "http://100.100.4.2:8080", "http://hub.tail1.ts.net"] {
        #expect(GitHubConnectionState.maySendSecret(to: URL(string: ok)!), "\(ok)")
    }
    for bad in ["http://tangent.example", "http://192.168.1.4:8080", "http://100.1.2.3", "http://127.0.0.1.evil.example"] {
        #expect(!GitHubConnectionState.maySendSecret(to: URL(string: bad)!), "\(bad)")
    }
}

@Test func reviewsSetupReadsOldAndNewServers() throws {
    func setup(_ s: String) throws -> ReviewsAPI.Setup { try JSONDecoder().decode(ReviewsAPI.Setup.self, from: Data(s.utf8)) }
    let old = try setup(#"{"enabled":false,"github_login":null,"missing":["github_account"],"ready":false}"#)
    #expect(!old.readsForMe && !old.firstRead && !old.needsReconnect)
    let first = try setup(#"{"enabled":true,"github_login":"ada","missing":[],"ready":true,"signed_in":true,"sync":{"at":null,"code":null,"message":null}}"#)
    #expect(first.readsForMe && first.firstRead)
    let expired = try setup(#"{"enabled":true,"github_login":"ada","missing":["sign_in"],"ready":false,"signed_in":false,"sync":{"at":"2026-12-29T00:00:00.000Z","code":"sign_in","message":"Reconnect."}}"#)
    #expect(expired.needsReconnect && !expired.readsForMe && !expired.firstRead)
}

@Test func theRepositorysRulesDecideTheReviewState() throws {
    func pr(_ extra: Row) throws -> PullRequest {
        try #require(PullRequest(row: ["id": "p", "user_id": "u", "repo": "a/b", "number": 1, "reviewers": [["login": "bo", "state": "approved"]]].merging(extra) { $1 }))
    }
    #expect(try pr([:]).status == .approved)
    #expect(try pr(["review_decision": "review_required"]).status == .reviewRequired, "one approval of two")
    #expect(try pr(["review_decision": "approved", "merge_state": "conflicts"]).mergeState == .conflicts)
    #expect(try pr(["requested": true]).waitsOnMe)
    #expect(try !pr(["requested": true, "state": "merged"]).waitsOnMe)
    #expect(try !pr(["participant": true]).waitsOnMe)
}
