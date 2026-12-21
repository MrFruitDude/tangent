import Foundation
import Testing
@testable import TangentKit

// Defects wave 8's verifiers found in the apps.

private let utc: Calendar = {
    var c = Calendar(identifier: .gregorian)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()

private func at(_ s: String) -> Date { Dates.parse(s)! }

private let snake: JSONDecoder = {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    return d
}()

// MARK: 1. Accounts survive a refused Keychain write (SEC-06)

/// A vault whose writes fail, like a locked or denied Keychain.
private final class RefusingVault: TokenVault, @unchecked Sendable {
    var refuse = true
    private var tokens: [String: String] = [:]
    func token(for account: String) -> String? { tokens[account] }
    func setToken(_ token: String, for account: String) throws {
        if refuse { throw TokenVaultError(status: -25308) }  // errSecInteractionNotAllowed
        tokens[account] = token
    }
    func removeToken(for account: String) { tokens[account] = nil }
}

@Test func aRefusedKeychainWriteIsReportedAndTheAccountStaysAsSignInAgain() throws {
    let defaults = UserDefaults(suiteName: "tangent-tests-\(UUID().uuidString)")!
    let vault = RefusingVault()
    var book = AccountBook(defaults: defaults, vault: vault)
    let good = URL(string: "https://one.example")!
    let id = book.add(ServerConfig(url: good, token: "tok-1"))
    // The failure is surfaced, and the account still works for this launch.
    #expect(book.lastError == TokenVaultError(status: -25308))
    #expect(book.lastError?.errorDescription?.contains("sign in again") == true)
    #expect(book.activeConfig?.token == "tok-1")
    #expect(!book.needsSignIn(id))

    // After a relaunch the token is gone, but the account is still listed, as "sign in again".
    let reopened = AccountBook(defaults: defaults, vault: vault)
    #expect(reopened.accounts.map(\.id) == [id])  // failed before the fix: the account was dropped (count 0)
    #expect(reopened.needsSignIn(id))
    #expect(reopened.activeConfig == nil)
    let row = try #require(reopened.switcherRows.first)
    #expect(row.needsSignIn && row.subtitle.hasPrefix("Sign in again"))

    // Signing in again reuses the account, and a working vault keeps it.
    vault.refuse = false
    var again = reopened
    let id2 = again.add(ServerConfig(url: good, token: "tok-2"))
    #expect(id2 == id && again.accounts.count == 1 && again.lastError == nil)
    #expect(AccountBook(defaults: defaults, vault: vault).activeConfig?.token == "tok-2")
}

@Test func aLostAccountDoesNotTakeOverFromOneThatIsStillSignedIn() {
    let defaults = UserDefaults(suiteName: "tangent-tests-\(UUID().uuidString)")!
    let vault = RefusingVault()
    vault.refuse = false
    var book = AccountBook(defaults: defaults, vault: vault)
    let a = book.add(ServerConfig(url: URL(string: "https://one.example")!, token: "a"))
    vault.refuse = true
    let b = book.add(ServerConfig(url: URL(string: "https://two.example")!, token: "b"))
    #expect(book.activeId == b)
    // Relaunch: b's token never reached the vault, so a (still signed in) opens; b waits.
    let reopened = AccountBook(defaults: defaults, vault: vault)
    #expect(reopened.accounts.count == 2)
    #expect(reopened.activeId == a && reopened.activeConfig?.token == "a")
    #expect(reopened.needsSignIn(b))
}

// MARK: 2. Adding or switching accounts starts over

@Test func aNewAccountStartsFromItsHomeWithNoOldTabsOrIssue() {
    var landing = HomeLanding()
    _ = landing.shouldLand(signedIn: true)  // the old account already landed
    let dirty = AccountNavigation(place: "project:p1", openIssueId: "i9", tabs: ["team:t1", "project:p1"], activeTab: 1,
                                  back: ["inbox"], forward: ["views"], selection: ["i9", "i10"], focusedIssueId: "i9",
                                  collapsedGroups: ["done"], landing: landing)
    let fresh = AccountNavigation<String>.fresh(start: "myIssues")
    #expect(fresh.place == "myIssues" && fresh.openIssueId == nil)
    #expect(fresh.tabs == ["myIssues"] && fresh.activeTab == 0)
    #expect(fresh.back.isEmpty && fresh.forward.isEmpty && fresh.selection.isEmpty && fresh.focusedIssueId == nil && fresh.collapsedGroups.isEmpty)
    #expect(fresh != dirty)
    // The new account's default home opens once its settings arrive.
    var next = fresh.landing
    let lands = next.shouldLand(signedIn: true)
    #expect(lands)  // before the fix connect() kept the old `landed` state, so this never fired
}

// MARK: 3. Timeline ticks follow the fiscal year (TEAM-03)

@Test func timelineQuarterAndYearTicksFollowTheFiscalYear() {
    let jan4 = at("2027-01-04T00:00:00.000Z")
    // April start: January 2027 is Q4 FY2027, as project chips say.
    let quarter = TimelineScale(zoom: .quarter, covering: [jan4], today: jan4, calendar: utc, fiscalStart: 4)
    #expect(quarter.ticks().filter(\.major).map(\.label) == ["Q3 FY2027", "Q4 FY2027", "Q1 FY2028", "Q2 FY2028"])  // before: ["Q4 2026", "Q1 2027", …]
    #expect(quarter.ticks().filter(\.major).first?.label == FuzzyDate.label("2026-10-01", .quarter, fiscalStart: 4))
    let year = TimelineScale(zoom: .year, covering: [jan4], today: jan4, calendar: utc, fiscalStart: 4)
    #expect(year.start == at("2025-04-01T00:00:00.000Z"))
    #expect(year.ticks().prefix(5).map(\.label) == ["FY2026", "Q2", "Q3", "Q4", "FY2027"])
    // A calendar fiscal year keeps the old labels.
    #expect(TimelineScale(zoom: .quarter, covering: [jan4], today: jan4, calendar: utc, fiscalStart: 1).ticks().filter(\.major).map(\.label) == ["Q4 2026", "Q1 2027", "Q2 2027", "Q3 2027"])
    #expect(TimelineScale(zoom: .year, covering: [jan4], today: jan4, calendar: utc, fiscalStart: 1).ticks().prefix(5).map(\.label) == ["2026", "Q2", "Q3", "Q4", "2027"])
}

// MARK: 4. Slack link rows read as channel and message

private func slackLink(metadata: Row, externalId: String = "C0SUPPORT/1765229000.000200", subtitle: String = "Slack message") -> TangentKit.Attachment {
    TangentKit.Attachment(row: ["id": "a1", "issue_id": "i1", "kind": "link", "title": "Slack message from Jo Requester", "subtitle": .string(subtitle),
                     "url": "https://acme.slack.com/archives/C0SUPPORT/p1765229000000200", "source": "slack", "external_id": .string(externalId),
                     "metadata": .object(metadata), "created_at": "2026-12-08T10:00:00Z"])!
}

@Test func slackLinkRowsNameTheChannelNotTheRawId() {
    let a = slackLink(metadata: ["channel": "C0SUPPORT", "ts": "1765229000.000200", "synced": false])
    #expect(a.externalLinkLine(detail: "Slack message", channelNames: ["C0SUPPORT": "support"]) == "#support · Slack message")
    // Before: "Slack #C0SUPPORT/1765229000.000200 · Slack message".
    #expect(a.externalLinkLine(detail: "Slack message") == "Slack message")
    #expect(a.externalLinkLine(detail: "Slack message")?.contains("C0SUPPORT") == false)
    // A synced thread, and a name the server sends itself.
    let synced = slackLink(metadata: ["channel": "C0SUPPORT", "channel_name": "help-desk", "synced": true], subtitle: "Synced thread")
    #expect(synced.externalLinkLine(detail: "Synced thread") == "#help-desk · Synced thread")
    #expect(slackLink(metadata: [:]).externalLinkLine(detail: "Synced thread", channelNames: ["C0SUPPORT": "support"]) == "#support · Synced thread", "the channel comes from the external id when metadata lacks it")
    #expect(slackLink(metadata: [:]).externalLinkLine(detail: "Synced thread") == "Slack · Synced thread")
    // Other sources keep "Zendesk #4512 · Open".
    let z = TangentKit.Attachment(row: ["id": "a2", "issue_id": "i1", "kind": "link", "source": "zendesk", "external_id": "4512", "url": "https://acme.zendesk.com/agent/tickets/4512", "created_at": "2026-12-08T10:00:00Z"])!
    #expect(z.externalLinkLine(detail: "Open") == "Zendesk #4512 · Open")
}

// MARK: 5. Slack settings act on the chosen install

private let twoInstalls = """
{
  "configured": {"install": true, "signing": true}, "can_manage": true,
  "urls": {"events": "e", "interactions": "i", "redirect": "r"}, "bot_scopes": [],
  "install": {"workspace_id": "T0ACME", "workspace_name": "Acme", "scopes": [], "missing_scopes": [], "needs_reauthorize": false, "unfurls": true},
  "installs": [
    {"workspace_id": "T0ACME", "workspace_name": "Acme", "scopes": [], "missing_scopes": [], "needs_reauthorize": false, "unfurls": true},
    {"workspace_id": "T0BETA", "workspace_name": "Beta", "scopes": [], "missing_scopes": [], "needs_reauthorize": false, "unfurls": false,
     "me": {"linked": false, "dm": false}}
  ],
  "me": {"linked": true, "dm": true},
  "subscriptions": [
    {"id": "s1", "workspace_id": "T0ACME", "target_kind": "project", "target_id": "p1", "channel_id": "C0ENG", "channel_name": "eng", "events": ["issue_created"]},
    {"id": "s2", "workspace_id": "T0BETA", "target_kind": "project", "target_id": "p1", "channel_id": "C0BETA", "channel_name": "beta-launch", "events": ["project_update"]}
  ],
  "asks": [
    {"channel_id": "C0HELP", "channel_name": "help", "team_id": "t1", "team_key": "TNG", "team_name": "Tangent", "workspace_id": "T0ACME"},
    {"channel_id": "C0ASK", "channel_name": "ask-beta", "team_id": "t1", "team_key": "TNG", "team_name": "Tangent", "workspace_id": "T0BETA"}
  ]
}
"""

@Test func slackSettingsListEveryInstallAndActOnTheChosenOne() throws {
    let s = try SlackStatus.decode(Data(twoInstalls.utf8))
    #expect(s.allInstalls.map(\.workspaceName) == ["Acme", "Beta"])
    #expect(s.chosen(nil)?.workspaceId == "T0ACME")
    let beta = try #require(s.chosen("T0BETA"))
    #expect(beta.workspaceName == "Beta")  // before the fix every action used `install`, the first
    #expect(s.chosen("T0GONE")?.workspaceId == "T0ACME", "an uninstalled choice falls back to the first")
    #expect(s.scoped(to: "T0BETA").routes.map(\.channelLabel) == ["#beta-launch"])
    #expect(s.scoped(to: "T0BETA").asks.map(\.channelLabel) == ["#ask-beta"])
    #expect(s.routes(.project, "p1", workspace: "T0ACME").map(\.channelLabel) == ["#eng"])
    #expect(s.me(in: beta).linked == false && s.me(in: s.chosen(nil)!).linked == true)
    // Every call names the chosen install.
    #expect(SlackRequest.disconnect(workspace: "T0BETA") == SlackRequest(path: "/api/slack/install?workspace_id=T0BETA", method: "DELETE", body: nil))
    #expect(SlackRequest.channels(workspace: "T0BETA").path == "/api/slack/channels?workspace_id=T0BETA")
    #expect(SlackRequest.unfurls(false, workspace: "T0BETA").body == ["unfurls": .bool(false), "workspace_id": .string("T0BETA")])
    #expect(SlackRequest.directMessages(true, workspace: "T0BETA").body?["workspace_id"] == .string("T0BETA"))
    #expect(SlackRequest.saveRoute(kind: .project, targetId: "p1", channel: SlackChannel(id: "C0BETA", name: "beta-launch"), events: ["project_update"], workspace: "T0BETA").body?["workspace_id"] == .string("T0BETA"))
    #expect(SlackRequest.install(workspace: nil).body == [:], "connecting another workspace names none")
    // A server with one install still decodes and lists it.
    let one = try SlackStatus.decode(Data(twoInstalls.replacingOccurrences(of: "\"installs\"", with: "\"ignored\"").utf8))
    #expect(one.allInstalls.map(\.workspaceId) == ["T0ACME"])
}

extension SlackRequest {
    init(path: String, method: String, body: [String: JSON]?) {
        self.init(path, method, workspace: nil, body: body)
    }
}

// MARK: 6. Importer copy and inline images

@Test func importCountsAreSingularForOne() throws {
    let json = #"{"id":"r1","source":"github","status":"done","summary":{"issues":1}}"#
    let r = try JSONDecoder().decode(ImportReview.self, from: Data(json.utf8))
    #expect(r.resultParts == ["1 issue"])  // before: "1 issues"
    let many = try JSONDecoder().decode(ImportReview.self, from: Data(#"{"id":"r2","source":"github","status":"done","summary":{"issues":12,"skipped_existing":3}}"#.utf8))
    #expect(many.resultParts == ["12 issues", "3 already there"])
    #expect(ImportPlan.chosenLine(chosen: 1, of: 1) == "1 of 1 issue will be imported")
    #expect(ImportPlan.chosenLine(chosen: 3, of: 12) == "3 of 12 issues will be imported")
}

@Test func inlineImagesInsideAParagraphAreFound() {
    let text = "Steps: open the app ![crash dialog](/api/files/f1) and tap Retry.\n![](/api/files/f2)\n`![not](/api/files/code)` and\n```\n![fenced](/api/files/f3)\n```"
    let found = MarkdownMedia.find(in: text)
    #expect(found.map(\.url) == ["/api/files/f1", "/api/files/f2"])  // before: the app's own-line pattern found only f2
    let inline = found[0]
    #expect(!inline.ownLine && inline.name == "crash dialog")
    #expect((text as NSString).substring(with: inline.line) == "Steps: open the app ![crash dialog](/api/files/f1) and tap Retry.")
    #expect(found[1].ownLine)
    // Two in one paragraph share its line, so they stack below it.
    let two = MarkdownMedia.find(in: "A ![a](/api/files/1) and ![b](/api/files/2) here")
    #expect(two.count == 2 && two[0].line == two[1].line)
}

// MARK: 7. AI settings and usage

private func provider(baseUrl: String? = nil, hasKey: Bool = true) -> AIProvider {
    let json = """
    {"id":"p1","kind":"anthropic","kind_label":"Anthropic","family":"anthropic","name":"Anthropic","base_url":\(baseUrl.map { "\"\($0)\"" } ?? "null"),
     "region":null,"has_key":\(hasKey),"default_model":null,"enabled":true,"created_at":"x","updated_at":"x"}
    """
    return try! snake.decode(AIProvider.self, from: Data(json.utf8))
}

@Test func testingANewAddressReusesTheSavedKey() throws {
    let saved = provider()
    // Unchanged form, empty key: the saved connection is tested, and its row shows the result.
    let same = AIRules.draftTestPlan(editing: "p1", kind: "anthropic", baseURL: "", region: "", key: "", saved: saved)
    #expect(same.savedId == "p1" && same.reuseKeyOf == nil)
    #expect(AIRules.testSlots(plan: same) == ["draft", "p1"])
    // New address, empty key: the draft test carries the connection so the server uses its key.
    let moved = AIRules.draftTestPlan(editing: "p1", kind: "anthropic", baseURL: "https://proxy.example", region: "", key: "", saved: saved)
    #expect(moved.reuseKeyOf == "p1" && moved.savedId == nil)
    let body = AIRules.draftTestBody(kind: "anthropic", name: "", baseURL: "https://proxy.example", region: "", key: "", model: "claude-sonnet-5-5", plan: moved)
    #expect(body["provider_id"] as? String == "p1" && body["use_saved_key"] as? Bool == true)  // before: no provider_id, and api_key "" was sent
    #expect(body["api_key"] == nil, "no empty key overrides the saved one")
    #expect(body["base_url"] as? String == "https://proxy.example" && body["model"] as? String == "claude-sonnet-5-5")
    // A server that can't reuse keys yet asks for one: the form says to retype it.
    #expect(AIRules.draftTestRefused("Anthropic needs an API key", plan: moved)?.message == AIRules.retypeKeyNote)
    #expect(AIRules.draftTestRefused("Anthropic needs an API key", plan: same) == nil)
    // A typed key is a plain draft test.
    #expect(AIRules.draftTestPlan(editing: "p1", kind: "anthropic", baseURL: "https://proxy.example", region: "", key: "sk-new", saved: saved) == .init())
    // Saving a form whose test worked shows "Connection works" on the row; a failed one clears it.
    let ok = AITestResult(ok: true, model: "claude-sonnet-5-5")
    #expect(AIRules.rowResultAfterSave(draftResult: ok) == ok)
    #expect(AIRules.rowResultAfterSave(draftResult: AITestResult(ok: false, message: "401")) == nil)
}

@Test func sessionDetailTimesAreLocalAndTheBlockedBannerIsNeutralForOthers() throws {
    let zurich = TimeZone(identifier: "Europe/Zurich")!
    let shown = AIRules.localTime("2026-12-09T13:05:00.000Z", timeZone: zurich, locale: Locale(identifier: "en_US"))
    #expect(shown.hasPrefix("Dec 9") && shown.hasSuffix("14:05"))  // before: "2026-12-09 13:05" (UTC); now "Dec 9 at 14:05"
    let json = """
    {"id":"s1","user_id":"u2","user_name":"Jonas Weber","feature":"agent","model":"m","status":"blocked","started_at":"2026-12-09T13:05:00Z","spend_micros":270000,
     "messages":[],"calls":[],"blocked":{"scope":"person","limit_micros":260000,"spent_micros":270000,"resets_at":"x",
     "message":"Your AI spend limit is reached. New agent work waits until the limit is raised or it resets; then reply or run it again."}}
    """
    let d = try snake.decode(AISessionDetail.self, from: Data(json.utf8))
    let other = try #require(AIRules.blockedBanner(d, meId: "admin"))
    #expect(other.title == "Spend limit reached for Jonas Weber: $0.27 of $0.26")
    #expect(other.message.hasPrefix("Jonas Weber's AI spend limit is reached") && !other.message.contains("Your"))  // before: the server's "Your …"
    let mine = try #require(AIRules.blockedBanner(d, meId: "u2"))
    #expect(mine.message.hasPrefix("Your AI spend limit"))
}

// MARK: 8. Slack routing lives in the bell (INT-14)

@Test func theBellHoldsFollowingAndSlackChannelsForProjectsAndInitiatives() throws {
    let s = try SlackStatus.decode(Data(twoInstalls.utf8))
    let channels = [SlackChannel(id: "C0ENG", name: "eng"), SlackChannel(id: "C0OPS", name: "ops")]
    let project = NotificationBell(kind: .project, targetId: "p1", following: .toggle(true), status: s, channels: channels, workspace: "T0ACME")
    #expect(project.label == "Following · #eng")
    #expect(project.active && project.slackConnected)
    #expect(project.routes.map(\.channelLabel) == ["#eng"], "only the chosen install's channels")
    #expect(project.addable.map(\.name) == ["ops"])
    let quiet = NotificationBell(kind: .project, targetId: "p2", following: .toggle(false), status: s, channels: channels)
    #expect(quiet.label == "Follow" && !quiet.active)
    // Initiatives get the same bell, with news by role and Slack channels.
    let initiative = NotificationBell(kind: .initiative, targetId: "i1", following: .automatic("You get this initiative's news as its owner"), status: s, channels: channels)
    #expect(initiative.label == "Notifications" && initiative.slackConnected && initiative.addable.count == 2)
    // Without Slack, the bell still follows and says Slack isn't connected.
    let none = NotificationBell(kind: .project, targetId: "p1", following: .toggle(false), status: nil, channels: channels)
    #expect(!none.slackConnected && none.routes.isEmpty && none.addable.isEmpty && none.slackTitle == "Slack isn't connected")
}
