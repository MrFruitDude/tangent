import Foundation
import Testing
@testable import TangentKit

private let gitlabSample = """
{
  "connection": {"id": "c1", "base_url": "https://gitlab.example.com", "domain": "gitlab.example.com", "username": "tangent-bot", "version": "16.11.2-ee",
                 "scopes": ["api"], "can_write": true, "webhook_url": "https://t.example/api/gitlab/webhook", "webhook_secret": "glsec_1",
                 "status": "active", "last_error": null, "last_success_at": null, "connected_at": "2026-12-10T00:00:00Z"},
  "webhook_url": "https://t.example/api/gitlab/webhook",
  "triggers": ["Push events", "Comments", "Merge request events", "Pipeline events"],
  "min_version": "15.6",
  "settings": {"linkbacks": true, "linkbacks_private": false},
  "autolinks": {"integration": "youtrack", "project_url": "https://t.example", "issues_url": "https://t.example/issue/:id"},
  "editable": true
}
"""

@Test func gitLabStateDecodesTheConnectionAndAutolinks() throws {
    let s = try JSONDecoder().decode(GitLabState.self, from: Data(gitlabSample.utf8))
    let c = try #require(s.connection)
    #expect(c.title == "Self-hosted · gitlab.example.com")
    #expect(c.detail == "GitLab 16.11.2-ee · Linkbacks post as @tangent-bot")
    #expect(c.webhookSecret == "glsec_1")
    #expect(s.triggers.count == 4 && s.minVersion == "15.6")
    #expect(s.autolinks.issuesUrl == "https://t.example/issue/:id")
    var readOnly = c
    readOnly.canWrite = false
    #expect(readOnly.detail.contains("no linkbacks"))
    let empty = try JSONDecoder().decode(GitLabState.self, from: Data(gitlabSample.replacingOccurrences(of: #""webhook_secret": "glsec_1","#, with: "").utf8))
    #expect(empty.connection?.webhookSecret == nil, "members get no secret")
}

@Test func gitLabDraftNormalizesAndValidates() {
    #expect(GitLabDraft(token: "t").normalizedBase == "https://gitlab.com")
    #expect(GitLabDraft(token: "").problem(updating: false) != nil)
    #expect(GitLabDraft(token: "").problem(updating: true) == nil, "an update keeps the stored token")
    let selfHosted = GitLabDraft(selfHosted: true, baseUrl: "gitlab.example.com/", token: "t")
    #expect(selfHosted.normalizedBase == "https://gitlab.example.com")
    #expect(selfHosted.problem(updating: false) == nil)
    #expect(GitLabDraft(selfHosted: true, baseUrl: "https://gitlab.example.com/group", token: "t").problem(updating: false)?.contains("without a path") == true)
    #expect(selfHosted.body["token"] as? String == "t" && selfHosted.body["webhook_secret"] == nil)
}

@Test func originDraftAndAttachmentHosts() throws {
    #expect(OriginDraft(appId: "", privateKey: "x").problem(updating: false) == "Enter the Origin app's ID.")
    #expect(OriginDraft(appId: "app_01", privateKey: "nope").problem(updating: false)?.contains("Ed25519") == true)
    #expect(OriginDraft(appId: "app_01", privateKey: "-----BEGIN PRIVATE KEY-----\nAA\n-----END PRIVATE KEY-----").problem(updating: false) == nil)
    #expect(OriginDraft(appId: "app_01").problem(updating: true) == nil)
    let s = try JSONDecoder().decode(OriginState.self, from: Data("""
    {"connection": {"id": "o1", "app_id": "app_01", "api_url": "https://api.cursor.com/v1/origin", "webhook_url": "https://t.example/api/origin/webhook", "status": "active", "last_error": null},
     "webhook_url": "https://t.example/api/origin/webhook", "events": ["pull_request.created"], "settings": {"linkbacks": true, "linkbacks_private": true}, "editable": false}
    """.utf8))
    #expect(s.connection?.appId == "app_01" && s.settings.linkbacksPrivate && !s.editable)
    let gl = try #require(Attachment(row: ["id": "a1", "issue_id": "i1", "kind": "pull_request", "metadata": ["provider": "gitlab", "number": 7]]))
    let og = try #require(Attachment(row: ["id": "a2", "issue_id": "i1", "kind": "pull_request", "metadata": ["provider": "origin", "number": 17]]))
    let gh = try #require(Attachment(row: ["id": "a3", "issue_id": "i1", "kind": "pull_request", "metadata": ["number": 1]]))
    #expect([gl.codeHostName, og.codeHostName, gh.codeHostName] == ["GitLab", "Origin", "GitHub"])
}

private func prRow(_ provider: String, _ n: Int, _ subtitle: String?) -> TangentKit.Attachment? {
    var r: Row = ["id": .string("a\(n)"), "issue_id": "i1", "kind": "pull_request",
                  "metadata": .object(["provider": .string(provider), "number": .number(Double(n)), "repo": "tangent-dev/tangent"])]
    if let subtitle { r["subtitle"] = .string(subtitle) }
    return TangentKit.Attachment(row: r)
}

/// Wave 25 fix: GitLab merge requests read `!7` (GitLab's reference), not `#7`, in rows and
/// subtitles, including rows stored before the server wrote `!`; GitHub and Origin keep `#`.
@Test func gitLabMergeRequestsReadWithAnExclamationMark() throws {
    let gl = try #require(prRow("gitlab", 7, "tangent-dev/tangent !7"))
    #expect(gl.prReference == "!7")
    #expect(gl.codeLine(.titleRepo) == "tangent-dev/tangent !7")
    #expect(gl.codeLine(.title) == "!7")
    let old = try #require(prRow("gitlab", 7, "tangent-dev/tangent #7"))
    #expect(old.codeLine(.titleRepo) == "tangent-dev/tangent !7", "an older row is shown in GitLab's form")
    let bare = try #require(prRow("gitlab", 8, nil))
    #expect(bare.codeLine(.titleRepo) == "!8")
    let gh = try #require(prRow("github", 41, "acme/app #41"))
    #expect(gh.prReference == "#41")
    #expect(gh.codeLine(.titleRepo) == "acme/app #41")
    let og = try #require(prRow("origin", 17, nil))
    #expect(og.prReference == "#17")
    #expect(CodeHostReference.host(ofURL: "https://gitlab.com/g/p/-/merge_requests/7") == "gitlab")
    #expect(CodeHostReference.number(7, host: "gitlab") == "!7")
}
