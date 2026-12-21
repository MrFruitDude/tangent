import Foundation
import Testing
@testable import TangentKit

// Wave 10 follow-up: the Mac client follows the server's wave 10 API shapes. Each test names the line that
// failed before the change.

// MARK: 1. GitHub code access names its host

/// `GET /api/github/app` as the server sends it since wave 10: `code_access` is `[{host, repo}]`,
/// and the same `owner/name` sits on github.com and on a ghe.com domain.
private let newShape = """
{
  "hosts": [
    {"id": "h1", "kind": "github", "domain": "github.com", "app_id": "1", "app_slug": "tangent-app", "api_url": "https://api.github.com",
     "web_url": "https://github.com", "add_org_url": null, "features": ["pull_requests", "code_access"], "oauth": true,
     "webhook_url": "https://t.example/api/github/webhook", "status": "active", "last_error": null},
    {"id": "h2", "kind": "ghe_cloud", "domain": "acme.ghe.com", "app_id": "2", "app_slug": null, "api_url": "https://api.acme.ghe.com",
     "web_url": "https://acme.ghe.com", "add_org_url": null, "features": ["pull_requests", "code_access"], "oauth": false,
     "webhook_url": "https://t.example/api/github/webhook", "status": "active", "last_error": null}
  ],
  "installations": [
    {"installation_id": 1, "account_login": "tangent-dev", "account_type": "Organization", "host": "github.com", "repository_selection": "selected",
     "repositories": [{"full_name": "tangent-dev/tangent", "private": false, "code_access": true}], "suspended": false, "commit_linking": true, "enterprise_server": false},
    {"installation_id": 2, "account_login": "acme", "account_type": "Organization", "host": "acme.ghe.com", "repository_selection": "selected",
     "repositories": [{"full_name": "acme/app", "private": true, "code_access": false}, {"full_name": "acme/web", "private": true, "code_access": true}],
     "suspended": false, "commit_linking": false, "enterprise_server": false}
  ],
  "autolinks": [],
  "settings": {"linkbacks": true, "linkbacks_private": false, "ai_drafts": false, "commit_installation": null,
               "code_access": [{"host": "acme.ghe.com", "repo": "acme/web"}, {"host": "github.com", "repo": "acme/app"}, {"host": "github.com", "repo": "tangent-dev/tangent"}]},
  "editable": true
}
"""

@Test func gitHubCodeAccessDecodesHostAndRepoPairs() throws {
    // Before: `typeMismatch(Swift.String … "code_access", Index 0 … Expected to decode String but found a dictionary instead.)`,
    // so the whole GitHub settings page failed to load.
    let s = try JSONDecoder().decode(GitHubAppState.self, from: Data(newShape.utf8))
    #expect(s.codeAccess("tangent-dev/tangent"))
    #expect(s.codeAccess("acme/web"), "acme/web is opened on the host of the installation that has it")
    #expect(!s.codeAccess("acme/app"), "acme/app is opened on github.com, but its installation is on acme.ghe.com")
}

// MARK: 2. A skipped triage rule action reads as a sentence

@MainActor @Test func ruleSkippedHistoryEntriesReadAsASentence() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    let e = HistoryEntry(kind: "rule_skipped", at: "2026-12-09T10:00:00.000Z", actorId: "system-tangent", field: "assignee_id", from: nil,
                         to: .object(["rule_id": .string("r1"), "rule_name": .string("Route bugs"), "reason": .string("the assignee is no longer an active member who can see this team")]))
    // Before: nil, so the activity feed dropped the entry.
    #expect(ws.describe(e) == "skipped changing the assignee for rule “Route bugs”: the assignee is no longer an active member who can see this team")
    let labels = HistoryEntry(kind: "rule_skipped", at: "x", actorId: nil, field: "label_ids", from: nil, to: .object(["rule_name": .string("Tag"), "reason": .string("why")]))
    #expect(ws.describe(labels) == "skipped changing the labels for rule “Tag”: why")
    let bare = HistoryEntry(kind: "rule_skipped", at: "x", actorId: nil, field: "priority", from: nil, to: nil)
    #expect(ws.describe(bare) == "skipped changing the priority for a triage rule")
}

// MARK: 3. Redacted runs and ownership moves

/// Sam owns the automation, which moved to him from Maya; Lee is a member, Ada an admin.
@MainActor private func runsFixture(me: String) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "sam", "name": "Sam", "role": "member", "active": true], ["id": "maya", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "lee", "name": "Lee", "role": "member", "active": true], ["id": "ada", "name": "Ada", "role": "admin", "active": true]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering"]],
        "automations": [["id": "a1", "name": "Bug triage", "team_id": "eng", "enabled": true, "draft": false, "owner_id": "sam",
                         "owner_transferred_from": "maya", "owner_transferred_at": "2026-12-09T08:00:00.000Z",
                         "trigger": ["type": "webhook"], "instructions": "Triage it", "access": ["write": true, "teams": .null]]],
        "automation_runs": [
            // The redacted copy, exactly as the server sends it to everyone but `run_as` and admins.
            ["id": "r-redacted", "automation_id": "a1", "team_id": "eng", "trigger_kind": "webhook", "trigger": ["kind": "webhook", "label": "Webhook"],
             "target_kind": "issue", "target_id": .null, "dry_run": false, "status": "succeeded", "actions": [], "summary": [:], "outcome": .null, "error": .null,
             "session_id": .null, "started_by": .null, "run_as": "maya", "created_at": "2026-12-09T07:00:00.000Z", "started_at": "2026-12-09T07:00:00.000Z",
             "finished_at": "2026-12-09T07:00:04.000Z", "redacted": true],
            // In full, as Sam (its run_as) gets it.
            ["id": "r-full", "automation_id": "a1", "trigger_kind": "webhook", "trigger": ["kind": "webhook", "label": "Webhook"], "status": "succeeded",
             "run_as": "sam", "created_at": "2026-12-09T09:00:00.000Z", "actions": [], "summary": ["changed": [], "posted": []], "outcome": "Nothing to do."],
        ],
    ], seq: 1)
    ws.meId = me
    return ws
}

@MainActor @Test func redactedRunsShowNoDetails() throws {
    let ws = try runsFixture(me: "lee")
    let runs = Dictionary(uniqueKeysWithValues: AutomationRules.runs(ws, of: "a1").map { ($0.id, $0) })
    let r = try #require(runs["r-redacted"], "a redacted row decodes")
    #expect(r.status == "succeeded" && r.triggerLabel == "Webhook" && r.finished)
    // Before: hasDetails was true (`actions: []` and `summary: {}` aren't null), so the list read
    // "No actions" and the pane drew empty Changes and Messages panels.
    #expect(!r.hasDetails && r.summaryLine == "")
    #expect(AutomationRunSection.sections(r, seesDetails: false) == [.hiddenNote, .ask], "wave 18: viewers may ask about what they see")
    let full = try #require(runs["r-full"])
    #expect(full.hasDetails && full.summaryLine == "No actions")
}

@Test func gitHubCodeAccessIsPerHost() throws {
    let s = try JSONDecoder().decode(GitHubAppState.self, from: Data(newShape.utf8))
    #expect(s.settings.codeAccess.map(\.description) == ["acme.ghe.com/acme/web", "acme/app", "tangent-dev/tangent"])
    #expect(s.codeAccess("acme/app", host: "github.com") && !s.codeAccess("acme/app", host: "acme.ghe.com"))
    #expect(s.codeAccess("ACME/Web", host: "Acme.GHE.com"), "hosts and names compare without case")
    #expect(s.hosts(of: "acme/web") == ["acme.ghe.com"])
    #expect(s.hosts(of: "nobody/here") == ["github.com"], "a repository no installation lists is looked up on github.com")
    // The toggle names the host it is on.
    let body = try JSONSerialization.jsonObject(with: GitHubAppState.codeAccessBody(repo: "acme/web", enabled: true, host: "acme.ghe.com")) as? [String: Any]
    #expect(body?["host"] as? String == "acme.ghe.com" && body?["repo"] as? String == "acme/web" && body?["enabled"] as? Bool == true)
    let noHost = try JSONSerialization.jsonObject(with: GitHubAppState.codeAccessBody(repo: "a/b", enabled: false, host: nil)) as? [String: Any]
    #expect(noHost?["host"] == nil)
}

@Test func gitHubCodeAccessStillReadsBareNamesAsGitHubDotCom() throws {
    // A server from before wave 10 sends `["owner/name"]`.
    let old = #"{"linkbacks": true, "linkbacks_private": false, "ai_drafts": false, "commit_installation": null, "code_access": ["tangent-dev/tangent"]}"#
    let s = try JSONDecoder().decode(GitHubSettings.self, from: Data(old.utf8))
    #expect(s.codeAccess == [GitHubCodeRepo(host: "github.com", repo: "tangent-dev/tangent")])
    let state = GitHubAppState(settings: s)
    #expect(state.codeAccess("tangent-dev/tangent") && !state.codeAccess("tangent-dev/tangent", host: "acme.ghe.com"))
}

@MainActor @Test func runDetailsFollowRunAsAndTheEditorSaysOwnershipMoved() throws {
    let asLee = try runsFixture(me: "lee")
    let a = try #require(asLee.automation("a1"))
    #expect(a.ownerTransferredFrom == "maya" && a.ownerTransferredAt == ISO8601DateFormatter().date(from: "2026-12-09T08:00:00Z"))
    #expect(AutomationOwnership.transferNote(asLee, automation: a, relative: { _ in "this morning" }) == "Ownership moved from Maya Chen to Sam this morning. It runs with the new owner's access.")
    let asSam = try runsFixture(me: "sam")
    #expect(AutomationOwnership.transferNote(asSam, automation: a, relative: { _ in "today" }) == "Ownership moved from Maya Chen to Sam today. It runs with your access.")
    var never = a
    never.ownerTransferredFrom = nil
    #expect(AutomationOwnership.transferNote(asSam, automation: never, relative: { _ in "" }) == nil)

    let runs = Dictionary(uniqueKeysWithValues: AutomationRules.runs(asSam, of: "a1").map { ($0.id, $0) })
    let redacted = try #require(runs["r-redacted"]), full = try #require(runs["r-full"])
    #expect(redacted.redacted && redacted.runAs == "maya" && !full.redacted && full.runAs == "sam")
    // The new owner doesn't see the run Maya's access made; the admin and run_as do.
    #expect(!AutomationOwnership.seesRunDetails(asSam, automation: a, run: redacted))
    #expect(AutomationOwnership.seesRunDetails(asSam, automation: a, run: full))
    #expect(!AutomationOwnership.seesRunDetails(asLee, automation: a, run: full))
    #expect(AutomationOwnership.seesRunDetails(try runsFixture(me: "ada"), automation: a, run: redacted))
}
