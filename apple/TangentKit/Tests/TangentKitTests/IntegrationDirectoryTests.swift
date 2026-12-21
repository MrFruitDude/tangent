import Foundation
import Testing
@testable import TangentKit

// INT-83: the directory decodes every checked-in listing, as the server sends it (with health),
// and filters and groups them for the Settings page.

private let catalogURL = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().deletingLastPathComponent()
    .appendingPathComponent("docs/integrations/catalog.json")

/// The catalog with each entry's health key turned into what the server sends.
private func served(_ states: [String: String] = [:]) throws -> IntegrationDirectory {
    var json = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: catalogURL)) as? [String: Any])
    let entries = try #require(json["entries"] as? [[String: Any]])
    json["entries"] = entries.map { e -> [String: Any] in
        var e = e
        let key = e["health"] as? String ?? ""
        e["health"] = ["key": key, "state": states[e["id"] as? String ?? ""] ?? "available", "detail": "test"]
        return e
    }
    return try JSONDecoder().decode(IntegrationDirectory.self, from: JSONSerialization.data(withJSONObject: json))
}

@Test func directoryDecodesEveryListing() throws {
    let raw = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: catalogURL)) as? [String: Any])
    let d = try served(["github": "connected", "webhooks": "attention"])
    #expect(d.entries.count == (raw["entries"] as? [Any])?.count)
    #expect(d.entries.contains { $0.isFirstParty } && d.entries.contains { !$0.isFirstParty })
    let spike = try #require(d.entries.first { $0.id == "spike" })
    #expect(spike.install == .init(kind: "settings", target: "monitoring"))
    #expect(spike.dir == "DIR-196" && !spike.sharesHealth)
    #expect(InboundSetup.adapter(for: spike) == nil)
    let tally = try #require(d.entries.first { $0.id == "tally" })
    #expect(tally.install == .init(kind: "settings", target: "inbound"))
    #expect(tally.website == "https://tally.so")
    #expect(tally.dir == "DIR-144")
    #expect(d.summary.connected == 1 && d.summary.attention == 1)
    #expect(tally.sharesHealth)
    #expect(d.entries.first { $0.id == "inbound" }?.sharesHealth == false)
    // An inbound address makes every inbound listing "ready", but only Inbound counts as set up.
    let ready = try served(Dictionary(uniqueKeysWithValues: d.entries.filter { $0.health.key == "inbound" }.map { ($0.id, "connected") }))
    #expect(ready.entries.filter { $0.health.state == .connected }.count > 1)
    #expect(ready.summary.connected == 1)
}

@Test func directoryFiltersAndGroups() throws {
    let d = try served()
    let all = d.grouped()
    // Groups follow the catalog's category order and hold every listing once.
    let used = d.categories.map(\.id).filter { c in d.entries.contains { $0.category == c } }
    #expect(all.map(\.category.id) == used)
    #expect(all.flatMap(\.entries).count == d.entries.count)
    // Tangent's own listings come first in a group.
    let automation = try #require(all.first { $0.category.id == "automation" })
    let firstThird = automation.entries.firstIndex { !$0.isFirstParty } ?? automation.entries.count
    let trailing = automation.entries[firstThird...].filter { $0.isFirstParty }
    #expect(trailing.isEmpty)
    #expect(automation.entries.contains { $0.isFirstParty } && automation.entries.last?.isFirstParty == false)
    // Category and search narrow it; search matches name, publisher, summary and category name.
    let forms = d.grouped(category: "forms").flatMap(\.entries)
    #expect(!forms.isEmpty && forms.filter { $0.category != "forms" }.isEmpty)
    #expect(d.grouped(query: "TALLY").flatMap(\.entries).map(\.id) == ["tally"])
    #expect(d.grouped(query: "pull requests").flatMap(\.entries).map(\.id).contains("github"))
    #expect(d.grouped(query: "security", category: "monitoring").flatMap(\.entries).count >= 2)
    #expect(d.grouped(query: "no such product").isEmpty)
}

// INT-79 and the wave-20 knowledge listings: Notion is Tangent's own listing, set up when people
// hold live previews; the docs, whiteboard and portal apps group under one category and read as
// set up once their OAuth app is authorized.
@Test func knowledgeListingsGroupAndReadAsSetUp() throws {
    let d = try served(["notion": "connected"])
    let group = try #require(d.grouped(category: "knowledge").first)
    #expect(group.category.name == "Docs, whiteboards and portals")
    #expect(group.entries.first?.id == "notion", "Tangent's own listing comes first")
    let notion = try #require(d.entries.first { $0.id == "notion" })
    #expect(notion.isFirstParty && notion.health.key == "previews" && !notion.sharesHealth)
    #expect(d.summary.connected == 1)
    let ids = Set(group.entries.map(\.id))
    for id in ["glean", "guru", "cardinal", "slab", "slite", "gitbook", "whimsical", "hypercontext", "miro", "steelsync", "lindie", "helium-rooms", "roadmark", "cardboard", "lucidlane", "alignear"] {
        #expect(ids.contains(id), "\(id) is listed")
    }
    let miroApp = try JSONDecoder().decode(OAuthApp.self, from: Data("""
        {"clientId": "c1", "name": "Miro", "redirectUris": [], "developer": "Miro", "scopes": ["read", "write"], "public": true,
         "clientCredentials": false, "listing": "public", "installed": null, "authorizedUsers": 1}
        """.utf8))
    let mine = AppAuthorization(clientId: "c1", name: "Miro", scopes: ["read", "write"], authorizedAt: "2026-12-10T10:00:00Z")
    let withApps = d.withApps([miroApp], authorizations: [mine])
    let miro = try #require(withApps.entries.first { $0.id == "miro" })
    #expect(miro.health.state == .connected && miro.health.detail == "Authorized by you")
}

// Wave 20 fix: hosted AI clients that register under another name than their listing (Attio
// Agents as "Attio", Notion Custom Agents as "Notion", Builder.io MCP Server as "Builder.io",
// Systemprompt.io as "systemprompt") read "Authorized by you" once authorized, not "Ready ·
// Through the MCP endpoint". Notion's preview connection shares the name "Notion" but returns
// to another callback, so it doesn't light up Notion's agents.
@Test func hostedClientsMatchTheirListingByAliasOrRedirect() throws {
    let d = try served()
    let grants = [
        AppAuthorization(clientId: "c-attio", name: "Attio", scopes: ["read"], authorizedAt: "2026-12-10T10:00:00Z", redirectUris: ["https://app.attio.com/oauth/mcp/callback"]),
        AppAuthorization(clientId: "c-notion", name: "Notion", scopes: ["read", "write"], authorizedAt: "2026-12-10T10:00:00Z", redirectUris: ["https://www.notion.so/mcpoauthcallback"]),
        AppAuthorization(clientId: "c-builder", name: "Builder.io", scopes: ["read", "write"], authorizedAt: "2026-12-10T10:00:00Z", redirectUris: ["https://builder.io/api/v1/mcp/oauth/callback"]),
        // An older server that doesn't send redirect URIs: the client name alone decides.
        AppAuthorization(clientId: "c-sp", name: "systemprompt", scopes: ["read", "write"], authorizedAt: "2026-12-10T10:00:00Z"),
    ]
    let matched = d.withApps([], authorizations: grants)
    for id in ["attio-agents", "notion-agents", "builder-io", "systemprompt"] {
        let e = try #require(matched.entries.first { $0.id == id })
        #expect(e.health.state == .connected && e.health.detail == "Authorized by you", "\(id): \(e.health.detail)")
    }
    // Attio's agents don't light up Attio's CRM listing, which has the name "Attio" itself.
    let crm = try #require(matched.entries.first { $0.id == "attio" })
    #expect(crm.health.detail != "Authorized by you", "the agents' grant is not the CRM app's")
    // Notion's link-preview connection is also called "Notion", but its sign-in returns elsewhere.
    let previews = AppAuthorization(clientId: "c-np", name: "Notion", scopes: ["read"], authorizedAt: "2026-12-10T10:00:00Z", redirectUris: ["https://www.notion.so/externalintegrationauthcallback"])
    let agents = try #require(d.withApps([], authorizations: [previews]).entries.first { $0.id == "notion-agents" })
    #expect(agents.health.detail != "Authorized by you")
    // Testmo only builds links: its health is `links`, so it never reads connected from an API key.
    let testmo = try #require(d.entries.first { $0.id == "testmo" })
    #expect(testmo.health.key == "links" && testmo.sharesHealth)
}

@Test func reviewedDirectoryClientsRequireExplicitAssociationAndExactGrants() throws {
    var d = try served()
    let data = Data(#"""
    [
        {"clientId":"registered","name":"Relay Client","developer":"Bridge Labs","catalogId":"n8n","scopes":["read"],"workspace":false},
        {"clientId":"other","name":"n8n","developer":"Another publisher","scopes":["read"],"workspace":false},
        {"clientId":"workspace","name":"Workspace tools","scopes":["app:assignable"],"workspace":true}
    ]
    """#.utf8)
    d.published = try JSONDecoder().decode([IntegrationDirectory.Published].self, from: data)
    let grant = AppAuthorization(clientId: "registered", name: "Relay Client", scopes: ["read"], authorizedAt: "now")
    let joined = d.includingPublished(apps: [], authorizations: [grant])
    let n8n = try #require(joined.entries.first { $0.id == "n8n" })
    #expect(n8n.reviewed?.map(\.id) == ["registered"])
    #expect(n8n.reviewed?.first?.connected == true)
    #expect(n8n.health.state == .connected)
    #expect(joined.grouped(query: "bridge labs").first?.entries.first?.id == "n8n")
    let extra = joined.grouped(category: "published-apps").flatMap(\.entries)
    #expect(extra.count == 2)
    #expect(extra.allSatisfy { $0.health.state == .available })
    #expect(joined.includingPublished(apps: [], authorizations: []).entries.count == joined.entries.count)
    #expect(try #require(n8n.reviewed?.first).url(on: URL(string: "https://team.example")!, install: true)?.absoluteString
            == "https://team.example/apps/registered/install")
}

@Test func directoryLinksStayOnTheCurrentServer() throws {
    let base = try #require(URL(string: "https://team.example"))
    var client = IntegrationDirectory.Published(clientId: "abc-123", name: "Client", scopes: ["read"], workspace: false)
    #expect(client.url(on: base, install: false)?.absoluteString == "https://team.example/apps/abc-123")
    for bad in ["", "..", "/another/path", "x?y", "https://outside.example"] {
        client.clientId = bad
        #expect(client.url(on: base, install: true) == nil)
    }
    var setup = IntegrationDirectory.Setup(method: "oauth", instructions: "", registrationPath: "/oauth/apps/new?name=Test%20App")
    #expect(setup.registrationURL(on: base)?.absoluteString == "https://team.example/oauth/apps/new?name=Test%20App")
    for path in ["//outside.example/oauth/apps/new?name=test", "/oauth/authorize?client_id=x", "file:///tmp/file"] {
        setup.registrationPath = path
        #expect(setup.registrationURL(on: base) == nil)
    }
}

@Test func marketplaceLinksRequireAnExplicitWebDestinationAndCarryNoCredentials() throws {
    var d = try served()
    #expect(d.marketplaceURL == nil)
    for value in ["https://directory.example/marketplace", "http://127.0.0.1:8512/marketplace"] {
        d.marketplaceUrl = value
        #expect(d.includingPublished(apps: [], authorizations: []).marketplaceURL?.absoluteString == value)
    }
    for value in ["file:///tmp/test", "http://public.example/marketplace", "https://user@directory.example/",
                  "https://directory.example/?token=a", "https://directory.example/#secret", "/apps"] {
        d.marketplaceUrl = value
        #expect(d.marketplaceURL == nil)
    }
}
