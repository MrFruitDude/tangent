import Foundation
import Testing
@testable import TangentKit

private let sample = """
{
  "hosts": [
    {"id": "h1", "kind": "github", "domain": "github.com", "app_id": "424242", "app_slug": "tangent-app", "api_url": "https://api.github.com",
     "web_url": "https://github.com", "add_org_url": "https://github.com/apps/tangent-app/installations/new",
     "features": ["pull_requests", "status_rules", "commits", "linkbacks", "code_access", "autolinks"], "oauth": true,
     "webhook_url": "https://t.example/api/github/webhook", "status": "active", "last_error": null, "last_success_at": null},
    {"id": "h2", "kind": "ghes", "domain": "git.example.com", "app_id": "5", "app_slug": null, "api_url": "https://git.example.com/api/v3",
     "web_url": "https://git.example.com", "add_org_url": null, "features": ["pull_requests", "status_rules"], "oauth": false,
     "webhook_url": "https://t.example/api/github/webhook", "status": "error", "last_error": "HTTP 401", "last_success_at": null}
  ],
  "installations": [
    {"installation_id": 4100, "account_login": "tangent-dev", "account_type": "Organization", "host": "github.com", "repository_selection": "selected",
     "repositories": [{"full_name": "tangent-dev/tangent", "private": false, "code_access": true}], "suspended": false, "commit_linking": true, "enterprise_server": false},
    {"installation_id": 4200, "account_login": "other-org", "account_type": "Organization", "host": "github.com", "repository_selection": "all",
     "repositories": [{"full_name": "other-org/api", "private": true, "code_access": false}], "suspended": true, "commit_linking": false, "enterprise_server": false},
    {"installation_id": 7, "account_login": "corp", "account_type": "Organization", "host": "git.example.com", "repository_selection": "selected",
     "repositories": [{"full_name": "corp/app", "private": true, "code_access": false}], "suspended": false, "commit_linking": false, "enterprise_server": true}
  ],
  "autolinks": [{"key_prefix": "TNG-", "url_template": "https://t.example/issue/TNG-<num>"}],
  "settings": {"linkbacks": true, "linkbacks_private": false, "ai_drafts": true, "commit_installation": null, "code_access": [{"host": "github.com", "repo": "tangent-dev/tangent"}]},
  "editable": true
}
"""

@Test func gitHubAppStateDecodesHostsOrgsAndSettings() throws {
    let s = try JSONDecoder().decode(GitHubAppState.self, from: Data(sample.utf8))
    #expect(s.hosts.map(\.kind) == [.github, .ghes])
    #expect(s.hosts[1].isServer && s.hosts[1].lastError == "HTTP 401")
    #expect(s.hosts[0].kind.title == "GitHub.com")
    #expect(s.organizations(on: s.hosts[0]).map(\.accountLogin) == ["tangent-dev", "other-org"])
    #expect(s.organizations(on: s.hosts[1]).map(\.accountLogin) == ["corp"])
    #expect(s.installations[0].detail == "1 selected · Commit linking")
    #expect(s.installations[1].detail == "Suspended on GitHub · All repositories")
    #expect(s.codeAccess("Tangent-Dev/Tangent") && !s.codeAccess("other-org/api"))
    #expect(s.autolinkRepositories == ["tangent-dev/tangent", "other-org/api"], "Enterprise Server repositories are left out")
    #expect(s.settings.aiDrafts && s.settings.linkbacks && !s.settings.linkbacksPrivate)
    #expect(s.autolinks.first?.urlTemplate == "https://t.example/issue/TNG-<num>")
}

@Test func hostDraftChecksEachKindAndBuildsTheBody() {
    var d = GitHubHostDraft(kind: .gheCloud, domain: "https://Acme.ghe.com/", appId: "77", privateKey: "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----", webhookSecret: "s")
    #expect(d.normalizedDomain == "acme.ghe.com")
    #expect(d.problem() == nil)
    #expect(d.body["domain"] as? String == "acme.ghe.com")
    #expect(d.body["kind"] as? String == "ghe_cloud")
    d.domain = "acme.example.com"
    #expect(d.problem() != nil, "Enterprise Cloud needs a ghe.com domain")
    d = GitHubHostDraft(kind: .ghes, domain: "github.com", appId: "5", privateKey: "x PRIVATE KEY", webhookSecret: "s")
    #expect(d.problem() != nil, "github.com is not an Enterprise Server")
    d.domain = "git.example.com"
    #expect(d.problem() == nil)
    d.appId = "abc"
    #expect(d.problem() != nil)
    // Updating: secrets may stay empty and are left out of the body.
    let gh = GitHubHostDraft(kind: .github, appId: "424242", appSlug: "tangent-app", clientId: "Iv1.x", clientSecret: "sec")
    #expect(gh.problem() != nil)
    #expect(gh.problem(updating: true) == nil)
    #expect(gh.body["domain"] == nil)
    #expect(gh.body["private_key"] == nil && gh.body["webhook_secret"] == nil)
    #expect(gh.body["client_id"] as? String == "Iv1.x")
    let server = GitHubHostDraft(kind: .ghes, domain: "git.example.com", appId: "5", clientId: "x", clientSecret: "y")
    #expect(server.body["client_id"] == nil, "only github.com connects accounts")
    #expect(server.body["api_url"] == nil)
    var proxied = server
    proxied.apiUrl = " https://gh-proxy.example.com/api/v3 "
    #expect(proxied.body["api_url"] as? String == "https://gh-proxy.example.com/api/v3")
}

@Test func diffLinesAreSortedIntoKinds() {
    let diff = "diff --git a/src/sync.rs b/src/sync.rs\nindex 1..2 100644\n--- a/src/sync.rs\n+++ b/src/sync.rs\n@@ -1,2 +1,2 @@\n fn a() {}\n-old\n+new\n"
    let lines = DiffLine.parse(diff)
    #expect(lines.map(\.kind) == [.file, .hunk, .context, .removed, .added])
    #expect(lines[0].text == "src/sync.rs")
    #expect(DiffLine.parse(diff, limit: 2).count == 1)
}

@MainActor
@Test func placeholderAndRepoReadFromAttachments() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "teams": [["id": "t1", "key": "TNG", "name": "T"]],
        "issues": [["id": "i1", "team_id": "t1", "number": 1, "title": "x", "label_ids": []]],
        "attachments": [["id": "a1", "issue_id": "i1", "kind": "pull_request", "url": "https://github.com/o/r/pull/7", "title": "PR",
                         "metadata": ["repo": "o/r", "number": 7, "placeholder": true, "link": "closes"]]],
    ], seq: 1)
    let a = try #require(ws.attachments(for: "i1").first)
    #expect(a.prRepo == "o/r" && a.prNumber == 7 && a.fromPlaceholder)
}
