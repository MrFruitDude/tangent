import Foundation
import Testing
@testable import TangentKit

// Wave 15 Mac gaps (parity.md, "Wave 15"): the bug-capture listings in the directory, setting up
// an inbound adapter (its URL and signing secret) from Settings › Integrations, directory health
// from installed OAuth apps, comment Markdown without its markers, and estimate changes in
// the activity list.

private let root = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().deletingLastPathComponent()

/// The checked-in catalog as the server sends it, every listing "available" through its key.
private func directory() throws -> IntegrationDirectory {
    var json = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: root.appendingPathComponent("docs/integrations/catalog.json"))) as? [String: Any])
    let entries = try #require(json["entries"] as? [[String: Any]])
    json["entries"] = entries.map { e -> [String: Any] in
        var e = e
        let key = e["health"] as? String ?? ""
        e["health"] = ["key": key, "state": "available", "detail": key == "webhooks" ? "Through webhooks: No webhooks yet" : "Through the API: No API keys or OAuth apps yet"]
        return e
    }
    return try JSONDecoder().decode(IntegrationDirectory.self, from: JSONSerialization.data(withJSONObject: json))
}

// MARK: 1. Bug-capture listings

/// Every bug-capture row of wave 15 is in the directory, under its own category, and search finds them.
@Test func bugCaptureToolsAreListedInTheDirectory() throws {
    let d = try directory()
    let rows = [173, 175, 176, 180, 181, 183, 186, 187, 190, 191, 192, 194, 195, 197, 198, 201, 204, 205, 208, 211, 213, 214, 219, 243, 247, 274, 308, 335, 356]
    let listed = Set(d.entries.compactMap(\.dir))
    let missing = rows.map { String(format: "DIR-%03d", $0) }.filter { !listed.contains($0) }
    #expect(missing.isEmpty, "not in catalog.json: \(missing)")  // failed before: all 29 missing
    #expect(d.categories.contains { $0.id == "bugs" })
    for name in ["Jam", "Vercel", "Netlify", "Shake"] {
        #expect(d.grouped(query: name).flatMap(\.entries).contains { $0.name == name }, "search finds \(name)")
    }
    #expect(d.grouped(category: "bugs").flatMap(\.entries).count == rows.count)
}

// MARK: 2. Inbound adapters from the Mac

/// Listings with an inbound adapter (Vercel, Netlify, Canny, Featurebase, the forms) open the
/// adapter setup; others don't.
@Test func adapterListingsOfferSetup() throws {
    let d = try directory()
    func adapter(_ id: String) throws -> String? { InboundSetup.adapter(for: try #require(d.entries.first { $0.id == id })) }
    #expect(try adapter("vercel") == "vercel")
    #expect(try adapter("netlify") == "netlify")
    #expect(try adapter("canny") == "canny")
    #expect(try adapter("featurebase") == "featurebase")
    #expect(try adapter("tally") == "tally")
    #expect(try adapter("jam") == nil, "an OAuth client has no adapter")
    #expect(try adapter("inbound") == nil, "the generic address is its own section")
}

/// The adapter URL is the address plus the adapter; a generated secret meets the server's rule.
@Test func adapterURLAndSecret() throws {
    var t = InboundToken(id: "a1", teamId: "t1", label: "Vercel")
    #expect(InboundSetup.adapterURL(t, adapter: "vercel") == nil, "the URL is only known when the address is made")
    t.url = "https://tangent.example.com/api/inbound/tangent_in_abc"
    #expect(InboundSetup.adapterURL(t, adapter: "vercel") == "https://tangent.example.com/api/inbound/tangent_in_abc/vercel")
    let s = InboundSetup.generateSecret()
    #expect(InboundSetup.validSecret(s) && s.count >= 32)
    #expect(InboundSetup.generateSecret() != s)
    #expect(!InboundSetup.validSecret("short"), "the server wants 8 to 200 characters")
    #expect(!InboundSetup.secretHint("vercel").isEmpty && !InboundSetup.secretHint("netlify").isEmpty)
    // Addresses made for a listing are found again by their label.
    let list = [InboundToken(id: "1", teamId: "t1", label: "Vercel"), InboundToken(id: "2", teamId: "t1", label: "Vercel (web)"), InboundToken(id: "3", teamId: "t1", label: "Sentry")]
    #expect(InboundSetup.addresses(for: "Vercel", in: list).map(\.id) == ["1", "2"])
}

/// Making an address sends the signing secret; rotating makes a replacement with the same team,
/// label and presets and a new secret, then revokes the old one (the server has no in-place
/// change), and keeps the old one when the replacement fails.
@Test func adapterAddressesAreMadeAndRotatedWithASecret() async throws {
    let host = "inbound.test"
    let c = ServerConfig(url: URL(string: "http://\(host)")!, token: "t")
    let made = #"{"id": "n1", "token": "tangent_in_new", "team_id": "t1", "team_key": "TNG", "label": "Vercel", "url": "http://inbound.test/api/inbound/tangent_in_new", "signed": true, "template": {}}"#
    var session = StubServer.session(host: host, [.init(status: 201, body: made)])
    let created = try await InboundAPI.create(c, team: "t1", label: "Vercel", signingSecret: "s3cret-from-vercel", session: session)
    #expect(created.signed == true && created.url?.hasSuffix("tangent_in_new") == true)
    let first: [StubServer.Sent] = [.init(method: "POST", path: "/api/inbound-tokens", body: ["team": "t1", "label": "Vercel", "signing_secret": "s3cret-from-vercel"])]
    #expect(StubServer.requests(host) == first)

    // Rotating changes the secret in place (Wave16MacFixTests `rotatingAnAdapterSecretKeepsTheAddress`).
    session = StubServer.session(host: host, [.init(status: 400, body: #"{"error": {"message": "signing_secret must be 8-200 characters"}}"#)])
    await #expect(throws: (any Error).self) { try await InboundAPI.rotateSecret(c, id: "o1", secret: "x", session: session) }
    #expect(StubServer.requests(host).map(\.method) == ["PUT"], "one request; the address stays when it is refused")
}

// MARK: 3. Directory health from OAuth apps

private func app(_ name: String, developer: String? = nil, installed: Bool, users: Int) throws -> OAuthApp {
    let json = """
    {"clientId": "c-\(name)", "name": "\(name)", "redirectUris": [], "ownerId": "u1", "developer": \(developer.map { "\"\($0)\"" } ?? "null"),
     "webhookUrl": "https://example.com/hook", "scopes": ["read", "write"], "public": false, "clientCredentials": false, "listing": "private",
     "installed": \(installed ? #"{"scopes": ["read", "write"], "teamIds": []}"# : "null"), "authorizedUsers": \(users)}
    """
    return try JSONDecoder().decode(OAuthApp.self, from: Data(json.utf8))
}

/// An installed or authorized OAuth app sets its listing up, whatever the shared webhook count says.
@Test func installedOAuthAppsSetTheirListingUp() throws {
    let d = try directory()
    #expect(d.entries.first { $0.id == "attio" }?.health.detail == "Through webhooks: No webhooks yet")
    let apps = [try app("Attio", installed: true, users: 2), try app("sleekplan", installed: false, users: 1),
                try app("Productlane", installed: false, users: 0), try app("Cycle for Tangent", developer: "Cycle", installed: true, users: 0)]
    let mine = [AppAuthorization(clientId: "c-sleekplan", name: "sleekplan", scopes: ["read"], authorizedAt: "2026-12-09T10:00:00Z")]
    let h = d.withApps(apps, authorizations: mine)
    func health(_ id: String) throws -> IntegrationDirectory.Health { try #require(h.entries.first { $0.id == id }).health }
    #expect(try health("attio").state == .connected)
    #expect(try health("attio").detail == "Installed for the workspace · 2 people authorized")
    #expect(try health("sleekplan").state == .connected)
    #expect(try health("sleekplan").detail == "Authorized by you")
    #expect(try health("cycle").state == .connected, "matched by developer and name")
    #expect(try health("productlane").state == .available)
    #expect(try health("productlane").detail == "App registered, not installed yet")
    #expect(h.entries.first { $0.id == "attio" }?.sharesHealth == false, "an installed app counts as set up")
    #expect(h.summary.connected == d.summary.connected + 3)
    #expect(try health("harvestr") == (try #require(d.entries.first { $0.id == "harvestr" })).health, "no app: unchanged")
    #expect(try health("tally") == (try #require(d.entries.first { $0.id == "tally" })).health, "not an OAuth listing")
}

// MARK: 4. Comment Markdown without markers

/// What a read-only comment shows: the syntax goes, the words stay; raw HTML stays inert text.
@Test func readOnlyMarkdownHidesItsMarkers() {
    #expect(MarkdownBlocks.readingText("**GitHub** checks passed on [CI](https://ci.example.com/run/1)") == "GitHub checks passed on CI")  // failed before: no reading form
    #expect(MarkdownBlocks.readingText("_soon_ and *now*, `make test` and ~~old~~") == "soon and now, make test and old")
    #expect(MarkdownBlocks.readingText("# Title\n> quoted\n- one\n* two\n1. three\n- [ ] todo") == "Title\nquoted\n• one\n• two\n1. three\n[ ] todo")
    #expect(MarkdownBlocks.readingText("```swift\nlet a = **b**\n```\nafter") == "\nlet a = **b**\n\nafter", "code keeps its text")
    #expect(MarkdownBlocks.readingText("a <script>alert(1)</script> b") == "a <script>alert(1)</script> b", "HTML is shown as text, never run")
    #expect(MarkdownBlocks.readingText("ping [@Ada](tangent://user/u1)") == "ping [@Ada](tangent://user/u1)", "chips are left to the chip styling")
    #expect(MarkdownBlocks.readingText("![shot](/api/files/1)") == "![shot](/api/files/1)", "media keeps its own drawing")
    #expect(MarkdownBlocks.readingText("2 * 3 * 4 and snake_case_name") == "2 * 3 * 4 and snake_case_name")
    // The ranges line up with the source, so styling can hide them without changing the text.
    let s = MarkdownBlocks.readingSyntax(in: "- **a**")
    #expect(s.bullets == [0])
    #expect(s.hidden == [NSRange(location: 2, length: 2), NSRange(location: 5, length: 2)])
}

// Wave 20 fix: a description in its editor reads formatted, like read-only text, and shows its
// syntax only on the lines being written (or the whole code block holding the caret).
@Test func editorRevealsSyntaxOnlyAroundTheCaret() {
    let text = "**Steps** in [Run #41](https://ci.example.com/41)\n```sh\nmake test\n```\n- done"
    let ns = text as NSString
    // Not focused: nothing revealed, everything reads formatted.
    #expect(MarkdownBlocks.revealedRange(in: text, selection: NSRange(location: 0, length: 0), focused: false) == nil)
    #expect(MarkdownBlocks.editingText(text, selection: NSRange(location: 0, length: 0), focused: false) == "Steps in Run #41\n\nmake test\n\n• done")
    // Caret on the first line: its syntax shows, the rest stays formatted.
    #expect(MarkdownBlocks.editingText(text, selection: NSRange(location: 3, length: 0), focused: true) == "**Steps** in [Run #41](https://ci.example.com/41)\n\nmake test\n\n• done")
    // Caret inside the code block: both fences show.
    let inCode = ns.range(of: "make").location
    #expect(MarkdownBlocks.editingText(text, selection: NSRange(location: inCode, length: 0), focused: true) == "Steps in Run #41\n```sh\nmake test\n```\n• done")
    // A selection across lines reveals each of them.
    let r = MarkdownBlocks.revealedRange(in: text, selection: NSRange(location: 0, length: ns.range(of: "- done").location + 1), focused: true)
    #expect(r.map(NSMaxRange) == ns.length)
}

// MARK: 5. Estimate changes in activity

/// Estimate changes read in the team's scale: points, or T-shirt sizes.
@MainActor @Test func estimateChangesReadInTheTeamsScale() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Ada"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "estimates_enabled": true, "estimate_scale": "fibonacci"],
                  ["id": "t2", "key": "DES", "name": "Design", "estimates_enabled": true, "estimate_scale": "tshirt"]],
    ], seq: 1)
    func e(_ from: JSON?, _ to: JSON?, team: String) -> String? {
        ws.describe(HistoryEntry(kind: "changed", at: "2026-12-09T10:00:00.000Z", actorId: "u1", field: "estimate", from: from, to: to), team: team)
    }
    #expect(e(.null, .number(3), team: "t1") == "set the estimate to 3 points")
    #expect(e(.number(2), .number(3), team: "t1") == "changed the estimate from 2 points to 3 points")
    #expect(e(.number(1), .null, team: "t1") == "removed the estimate")
    #expect(e(.null, .number(3), team: "t2") == "set the estimate to M")  // failed before: "3 points" on a T-shirt team
    #expect(e(.number(3), .number(5), team: "t2") == "changed the estimate from M to L")
    #expect(e(.null, .number(1), team: "t1") == "set the estimate to 1 point")
}

@Test func allQuietSetupUsesAnIDOnlyTemplate() throws {
    let entry = try #require(try directory().entries.first { $0.id == "allquiet" })
    #expect(InboundSetup.adapter(for: entry) == "allquiet")
    #expect(entry.health.key == "allquiet")
    let token = try JSONDecoder().decode(InboundToken.self, from: Data(#"{"id":"a","team_id":"t","allquiet_region":"eu","url":"https://example.org/api/inbound/a/"}"#.utf8))
    #expect(token.allQuietRegion == "eu")
    let url = try #require(InboundSetup.adapterURL(token, adapter: "allquiet"))
    let secret = InboundSetup.generateSecret()
    let template = try #require(InboundSetup.allQuietTemplate(url: url, secret: secret))
    let json = try #require(JSONSerialization.jsonObject(with: Data(template.utf8)) as? [String: Any])
    #expect(json["method"] as? String == "POST")
    #expect(json["url"] as? String == "https://example.org/api/inbound/a/allquiet")
    #expect(json["body"] as? [String: [String: String]] == ["json": ["id": "{{id}}"]])
    #expect(json["headers"] as? [String: String] == ["Content-Type": "application/json", "X-Tangent-Secret": secret])
    #expect(InboundSetup.allQuietTemplate(url: url, secret: "{{untrusted}}") == nil)
    #expect(InboundSetup.validAllQuietKey("  abcdefgh  "))
    #expect(!InboundSetup.validAllQuietKey("abc defgh"))
}

@Test func betterStackListsOnlyDistinctChatsAndScopesEachFinding() throws {
    let entry = try #require(try directory().entries.first { $0.id == "betterstack" })
    #expect(entry.health.key == "betterstack")
    #expect(InboundSetup.adapter(for: entry) == "betterstack")
    let row = #"{"type":"chat","id":"12","attributes":{"name":"Checkout","status":"idle","team_id":"t1","team_name":"Production"}}"#
    func list(_ rows: String) throws -> BetterStack.Page {
        try BetterStack.decodeList(Data(#"{"data":[\#(rows)],"pagination":{"next":"https://invalid.example/path"}}"#.utf8))
    }
    let page = try list(row)
    #expect(page.hasMore)
    #expect(throws: BetterStack.Failure.self) { try list(row + "," + row) }
    #expect(throws: BetterStack.Failure.self) { try list(row.replacingOccurrences(of: "12", with: "../users")) }
    let chat = try #require(page.chats.first)
    let detail = """
    {"data":{"type":"chat","id":"12","attributes":{"name":"Checkout","status":"idle","team_id":"t1","team_name":"Production",
      "pending_confirmations":[{"tool_input":{"secret":"private"}}],"messages":[
      {"id":"1","message_type":"user","text":"private","artifacts":[{"type":"report","content":"private"}]},
      {"id":"2","message_type":"ai","text":"Earlier"},
      {"id":"3","message_type":"ai","text":"Latest","artifacts":[{"type":"report","title":"Fix","content":"Details"},{"type":"file","content":"private"}]},
      {"id":"4","message_type":"ai","text":null}]}}}
    """
    let findings = try BetterStack.decodeFindings(Data(detail.utf8), for: chat)
    #expect(findings.map(\.text) == ["Details", "Latest", "Earlier"])
    #expect(findings.first?.title == "Fix")
    #expect(findings.allSatisfy { !$0.description.contains("private") })
    #expect(Set(findings.map(\.source)).count == 3)
    for (from, to) in [("t1","t2"), ("12","13"), ("idle","processing"), ("idle","awaiting_confirmation")] {
        let changed = detail.replacingOccurrences(of: from, with: to)
        #expect(throws: BetterStack.Failure.self) { try BetterStack.decodeFindings(Data(changed.utf8), for: chat) }
    }
}
