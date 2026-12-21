import Foundation
import Testing
@testable import TangentKit

@Test func keySummariesNameLevelsAndTeams() {
    let key: (String) -> String? = { ["t1": "TNG", "t2": "OTH"][$0] }
    #expect(APIAccessRules.summary(scopes: nil, teamIds: nil, teamKey: key) == "Full access")
    #expect(APIAccessRules.summary(scopes: ["read", "issues:create"], teamIds: nil, teamKey: key) == "Read, Create issues · All teams")
    #expect(APIAccessRules.summary(scopes: ["read", "write"], teamIds: ["t1", "gone"], teamKey: key) == "Read, Write · TNG, Hidden team")
}

@Test func mintBodiesFollowTheServersRules() {
    // Nothing chosen: a full-access key, as before scoped keys existed.
    let full = APIAccessRules.mintBody(label: "  ", levels: [], teamIds: [])
    #expect(full["label"] as? String == "API key" && full["scopes"] == nil && full["teamIds"] == nil)
    // Levels keep menu order.
    let scoped = APIAccessRules.mintBody(label: "ci", levels: ["comments:create", "read"], teamIds: [])
    #expect(scoped["scopes"] as? [String] == ["read", "comments:create"])
    // Teams without levels: read and write; admin is dropped from a team-limited key.
    #expect(APIAccessRules.mintBody(label: "x", levels: [], teamIds: ["t1"])["scopes"] as? [String] == ["read", "write"])
    #expect(APIAccessRules.mintBody(label: "x", levels: ["admin", "read"], teamIds: ["t1"])["scopes"] as? [String] == ["read"])
    #expect(APIAccessRules.mintBody(label: "x", levels: ["admin"], teamIds: ["t1"])["scopes"] as? [String] == ["read", "write"])
}

@Test func outsideAuthorsComeFromTheSyncedColumn() {
    let issue = Issue(row: ["id": "i", "team_id": "t", "title": "Printer", "state_id": "s",
                            "created_as": .object(["name": "Dana Customer", "icon_url": "https://vendor.example/d.png"])])!
    #expect(issue.createdAs == OutsideAuthor(.object(["name": "Dana Customer", "icon_url": "https://vendor.example/d.png"])))
    #expect(issue.createdAs?.name == "Dana Customer")
    let comment = Comment(row: ["id": "c", "issue_id": "i", "body": "hi", "created_as": .string(#"{"name":"Dana","icon_url":null}"#)])!
    #expect(comment.createdAs?.name == "Dana" && comment.createdAs?.iconUrl == nil)
    #expect(Comment(row: ["id": "c", "issue_id": "i", "body": "hi"])!.createdAs == nil)
}

@Test func installedAppPortraitUsesTheOutsidePerson() {
    let author = OutsideAuthor(.string(#"{"name":"Dana J. Customer","icon_url":"https://vendor.example/d.png"}"#))
    #expect(author?.portraitURL?.absoluteString == "https://vendor.example/d.png")
    #expect(author?.initials == "DJ")
    #expect(APIAccessRules.byline("Helpdesk", author) == "Dana J. Customer via Helpdesk")
    for path in ["file:///tmp/local.png", "/api/files/avatar", "https://user:pass@example.org/icon", "data:image/png,foo", "https:broken"] {
        let invalid = OutsideAuthor(.object(["name": "Éva", "icon_url": .string(path)]))
        #expect(invalid?.portraitURL == nil)
        #expect(invalid?.initials == "É")
    }
}

@Test func appRequestNotificationsReadAsSentences() {
    let n = InboxNotification(row: ["id": "n", "user_id": "a", "kind": "app_request",
                                    "data": .object(["app_name": "Clipper", "reason": "I clip threads"])])!
    #expect(n.kind == .appRequest && n.isAppRequest && n.issueId == nil)
    #expect(n.appRequestSentence(who: "Mia") == "Mia asks to use Clipper: I clip threads")
    let ok = InboxNotification(row: ["id": "n2", "user_id": "m", "kind": "app_request_approved", "data": .object(["app_name": "Clipper"])])!
    #expect(ok.appRequestSentence(who: "Adam") == "Adam approved Clipper")
    #expect(InboxNotification(row: ["id": "n3", "user_id": "m", "kind": "app_request_declined"])!.kind == .appRequestDeclined)
}

@Test func decodesTheServersListings() throws {
    let keys = #"{"keys":[{"id":"k","label":"ci","scopes":["read"],"teamIds":["t1"],"createdAt":"2026-12-08T00:00:00.000Z","userId":"u","userName":"Mia","userEmail":null}]}"#
    struct R: Decodable { var keys: [APIKey] }
    let k = try JSONDecoder().decode(R.self, from: Data(keys.utf8)).keys[0]
    #expect(k.scopes == ["read"] && k.teamIds == ["t1"] && k.userEmail == nil)
    let app = #"{"clientId":"c","name":"Clipper","redirectUris":["https://x"],"ownerId":"u","description":null,"developer":null,"developerUrl":null,"iconUrl":null,"webhookUrl":null,"scopes":["read"],"public":true,"clientCredentials":false,"listing":"none","showcase":[],"actorUserId":null,"installed":null,"authorizedUsers":2}"#
    let a = try JSONDecoder().decode(OAuthApp.self, from: Data(app.utf8))
    #expect(a.webhookEvents == nil)
    for choice in [[], ["IssueSLA", "AppUserNotification"]] {
        var json = try #require(JSONSerialization.jsonObject(with: Data(app.utf8)) as? [String: Any])
        json["webhookEvents"] = choice
        let configured = try JSONDecoder().decode(OAuthApp.self, from: JSONSerialization.data(withJSONObject: json))
        #expect(configured.webhookEvents == choice)
    }
    #expect(a.public && a.authorizedUsers == 2 && a.installed == nil)
}

@Test func directorySubmissionsSeparateLocalAndPublicInstallsAndBindReviewToTheDraft() {
    let local = DirectoryAction.submit(catalog: " ", install: "", images: "").payload
    #expect(local.count == 1 && local["showcase"] as? [String] == [])
    let shared = DirectoryAction.submit(catalog: " n8n ", install: " https://example.org/start ", images: " https://example.org/1.png\n\nhttps://example.org/2.png ").payload
    #expect(shared["catalogId"] as? String == "n8n")
    #expect(shared["marketplaceInstallUrl"] as? String == "https://example.org/start")
    #expect(shared["showcase"] as? [String] == ["https://example.org/1.png", "https://example.org/2.png"])
    let decision = DirectoryAction.review(approve: false, revision: "abc").payload
    #expect(decision["approve"] as? Bool == false && decision["ifRevision"] as? String == "abc")
    #expect(DirectoryAction.withdraw.payload["withdraw"] as? Bool == true)
}

@Test func bylinesCreditOutsidePeopleViaTheApp() {
    #expect(APIAccessRules.byline("Mia", nil) == "Mia")
    #expect(APIAccessRules.byline(nil, nil) == "Someone")
    let dana = OutsideAuthor(.object(["name": "Dana Customer"]))
    #expect(APIAccessRules.byline("Helpdesk", dana) == "Dana Customer via Helpdesk")
}

/// MEM-07: approving or declining an app request is an owner power above admins; admins see
/// requests but get no Approve/Decline buttons (the server answers 403).
@Test func onlyOwnersDecideAppRequests() {
    let role = { (r: String) in User(row: ["id": .string(r), "name": .string(r), "role": .string(r)]) }
    #expect(APIAccessRules.canDecideAppRequests(role("owner")))
    #expect(!APIAccessRules.canDecideAppRequests(role("admin")))
    #expect(!APIAccessRules.canDecideAppRequests(role("member")))
    #expect(!APIAccessRules.canDecideAppRequests(nil))
    // Admins still see every request.
    #expect(APIAccessRules.seesAllAppRequests(role("admin")) && !APIAccessRules.seesAllAppRequests(role("member")))
}

@Test func issueActionsWithTheSameKeyStayDistinctByApp() throws {
    let data = Data(#"[{"app_id":"one","app":"TestOrchestrator","key":"generate","label":"Generate tests","description":"Draft cases"},{"app_id":"two","app":"QA","key":"generate","label":"Create plan"}]"#.utf8)
    let actions = try JSONDecoder().decode([IssueAppAction].self, from: data)
    #expect(actions.map(\.id) == ["one/generate", "two/generate"])
    #expect(actions.first?.description == "Draft cases")
    #expect(actions.last?.description == nil)
}

@Test func editorRegistrationAndSetupExposeOnlyThePublicClient() throws {
    let server = try #require(URL(string: "https://example.test:8443/workspace?token=old#tab"))
    let form = try #require(APIAccessAPI.editorRegistrationURL(server))
    #expect(form.path == "/oauth/apps/new")
    let fields = try #require(URLComponents(url: form, resolvingAgainstBaseURL: true)?.queryItems)
    let callbacks = ["vscode://tangent.tangent-connect/callback", "vscode-insiders://tangent.tangent-connect/callback"]
    #expect(fields.contains(URLQueryItem(name: "redirectUris", value: callbacks.joined(separator: ","))))
    #expect(fields.contains(URLQueryItem(name: "scopes", value: "read")))
    #expect(APIAccessAPI.editorSetup(server, clientID: "abc", callbacks: callbacks.reversed()) ==
        "https://example.test:8443/oauth/authorize?client_id=abc")
    #expect(APIAccessAPI.editorSetup(server, clientID: "abc", callbacks: callbacks + ["https://elsewhere.test"]) == nil)
    let insecure = try #require(URL(string: "http://example.test"))
    #expect(APIAccessAPI.editorSetup(insecure, clientID: "abc", callbacks: callbacks) == nil)
}
