import Foundation
import Testing
@testable import TangentKit

private func person(_ role: String) -> User {
    User(row: ["id": .string(role), "name": .string(role), "role": .string(role), "active": .bool(true)])!
}

@Test func settingsListIsShortAndInTwoGroups() {
    let owner = SettingsLayout.groups(me: person("owner"))
    #expect(owner.map(\.title) == ["You", "Workspace"])
    #expect(owner[0].entries.map(\.title) == ["Preferences", "Profile", "Notifications", "Security"])
    #expect(owner[1].entries.map(\.title) == ["General", "Members", "Teams", "Connectors", "Tangent Agent", "Data", "Advanced"])
    // Members don't see what only admins change; guests see their own pages only.
    #expect(SettingsLayout.groups(me: person("member"))[1].entries.map(\.page) == ["members", "teams", "integrations", "agent", "advanced"])
    #expect(SettingsLayout.groups(me: person("guest")).map(\.title) == ["You"])
}

/// A saved link or automation may open a page the list no longer has: an entry stays lit.
@Test func everyOldPageBelongsToAnEntry() {
    let entries = Set(SettingsLayout.groups(me: person("owner")).flatMap(\.entries).map(\.page))
    let old = ["teams", "pulse", "team", "members", "integrations", "preferences", "account", "auditLog", "labels", "api", "templates", "emoji", "ai",
               "usage", "agent", "agentPersonal", "imports", "workspace", "notifications", "automations", "agents", "projects", "releases", "security",
               "workspaceSecurity", "identity", "asks", "codeReviews", "mcpConnectors", "services", "advanced"]
    for page in old { #expect(entries.contains(SettingsLayout.listed(page)), "\(page)") }
    #expect(SettingsLayout.listed("team") == "teams")
    #expect(SettingsLayout.listed("auditLog") == "advanced")
    #expect(SettingsLayout.drawn("agentPersonal") == "agent" && SettingsLayout.drawn("api") == "api")
}

@Test func linksToOtherServicesLeaveConnectors() {
    #expect(SettingsLayout.connectorsHolds("integrations-github"))
    #expect(!SettingsLayout.connectorsHolds("integrations-github-branch"))
    #expect(SettingsLayout.connectorsHolds("integrations-mcp"))
    #expect(!SettingsLayout.connectorsHolds("integrations-slack"))
    #expect(!SettingsLayout.connectorsHolds("integrations-gitlab"))
}

@Test func teamSectionsOpenTheirTab() {
    #expect(TeamSettingsTab.allCases.map(\.title) == ["General", "Members", "Statuses", "Cycles", "Labels", "Advanced"])
    #expect(TeamSettingsTab.holding("workflow") == .statuses)
    #expect(TeamSettingsTab.holding("cycle-calendar") == .cycles)
    #expect(TeamSettingsTab.holding("lifecycle") == .general)
    #expect(TeamSettingsTab.holding("slas") == .advanced)
    #expect(TeamSettingsTab.holding("asks-email") == nil)
}

@Test func forgettingServersKeepsTheOtherAccounts() throws {
    let suite = "tangent-forget-\(UUID())"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let vault = MemoryVault()
    var book = AccountBook(defaults: defaults, vault: vault)
    let gone = try #require(URL(string: "http://127.0.0.1:17879")), kept = try #require(URL(string: "https://tangent.example.org"))
    let id = book.add(ServerConfig(url: kept, token: "k"))
    let lost = book.add(ServerConfig(url: gone, token: "g"))
    book.forget(servers: [gone])
    #expect(book.accounts.map(\.id) == [id] && book.activeId == id)
    #expect(vault.token(for: lost) == nil && vault.token(for: id) == "k")
}
