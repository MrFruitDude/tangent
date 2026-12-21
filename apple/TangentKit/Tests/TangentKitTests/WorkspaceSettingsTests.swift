import Foundation
import Testing
@testable import TangentKit

/// Workspace settings, joining and several server accounts (TEAM-02..07, MEM-19, MEM-20, SEC-06).

@MainActor
@Test func theWorkspaceRowSyncsNameLogoKeyFiscalMonthAndDeletion() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    #expect(ws.info == nil)
    ws.replaceAll(entities: [
        "workspace": [["id": "workspace", "name": "Acme", "url_key": "acme", "logo_url": "/api/files/f1", "fiscal_year_start_month": 4]],
    ], seq: 3)
    let info = try #require(ws.info)
    #expect(info.name == "Acme" && info.urlKey == "acme" && info.logoUrl == "/api/files/f1" && info.fiscalYearStartMonth == 4)
    #expect(info.deletionDueAt == nil && info.initials == "A")
    // A scheduled deletion arrives as an op like any other change.
    ws.apply(ops: [Op(seq: 4, entity: "workspace", id: "workspace", kind: "upsert",
                      data: ["id": "workspace", "name": "Acme", "url_key": "acme", "fiscal_year_start_month": 4, "deletion_due_at": "2027-01-03T10:00:00.000Z"])])
    #expect(ws.info?.deletionDueAt != nil)
    #expect(ws.info?.logoUrl == nil)
}

@Test func workspaceSettingsRulesCheckTheUrlKeyAndDomains() {
    #expect(WorkspaceRules.validURLKey("acme-inc"))
    #expect(!WorkspaceRules.validURLKey("Acme"))
    #expect(!WorkspaceRules.validURLKey("-acme"))
    #expect(!WorkspaceRules.validURLKey("ab"))
    #expect(!WorkspaceRules.validURLKey("a--b"))
    #expect(WorkspaceRules.domains(in: "@acme.com, Example.org\nnot a domain") == ["acme.com", "example.org"])
    #expect(WorkspaceRules.monthNames.count == 12 && WorkspaceRules.monthNames[3] == "April")
}

@Test func theWorkspaceAnswerDecodesForAdminsAndMembers() throws {
    let admin = #"{"workspace":{"id":"workspace","name":"Acme","url_key":"acme","fiscal_year_start_month":1},"role":"admin","editable":true,"may_delete":false,"email":true,"approved_domains":["acme.com"],"invite_link":"https://t.example/join/join_x","chat_webhook":false,"deletion_code_sent":false}"#
    let a = try JSONDecoder().decode(WorkspaceAdmin.self, from: Data(admin.utf8))
    #expect(a.editable && !a.mayDelete && a.approvedDomains == ["acme.com"] && a.inviteLink?.hasSuffix("join_x") == true)
    let member = #"{"workspace":{"id":"workspace","name":"Acme","url_key":"acme","fiscal_year_start_month":1},"role":"member","editable":false,"may_delete":false,"email":false}"#
    let m = try JSONDecoder().decode(WorkspaceAdmin.self, from: Data(member.utf8))
    #expect(!m.editable && m.approvedDomains == [] && m.inviteLink == nil)
}

// MARK: Fiscal year (TEAM-03)

@Test func fuzzyDatesFollowTheFiscalYear() {
    // Calendar year: unchanged labels and edges.
    #expect(FuzzyDate.snap("2027-02-10", .quarter, end: true, fiscalStart: 1) == "2027-03-31")
    #expect(FuzzyDate.label("2027-02-10", .quarter, fiscalStart: 1) == "Q1 2027")
    // A fiscal year from April: February is in Q4 of the year ending March 2027.
    #expect(FuzzyDate.snap("2027-02-10", .quarter, end: false, fiscalStart: 4) == "2027-01-01")
    #expect(FuzzyDate.snap("2027-02-10", .year, end: false, fiscalStart: 4) == "2026-04-01")
    #expect(FuzzyDate.snap("2027-02-10", .year, end: true, fiscalStart: 4) == "2027-03-31")
    #expect(FuzzyDate.label("2027-02-10", .quarter, fiscalStart: 4) == "Q4 FY2027")
    #expect(FuzzyDate.label("2026-05-10", .half, fiscalStart: 4) == "H1 FY2027")
    #expect(FuzzyDate.label("2026-05-10", .year, fiscalStart: 4) == "FY2027")
    // From February: May is in May-July, the server's edges too.
    #expect(FuzzyDate.snap("2027-05-10", .quarter, end: true, fiscalStart: 2) == "2027-07-31")
    // The picker offers the fiscal year's periods.
    #expect(FuzzyDate.periodStarts(fiscalYear: 2027, .quarter, fiscalStart: 4) == ["2026-04-01", "2026-07-01", "2026-10-01", "2027-01-01"])
    #expect(FuzzyDate.periodStarts(fiscalYear: 2027, .quarter, fiscalStart: 1) == ["2027-01-01", "2027-04-01", "2027-07-01", "2027-10-01"])
    #expect(FuzzyDate.fiscalYear(of: "2027-02-10", fiscalStart: 4) == 2027)
    #expect(FuzzyDate.fiscalYear(of: "2027-05-10", fiscalStart: 4) == 2028)
}

// MARK: Accounts on several servers (TEAM-07, SEC-06)

@Test func theAccountBookKeepsTokensInTheVaultAndSwitchesWithoutSigningIn() throws {
    let defaults = UserDefaults(suiteName: "tangent-tests-\(UUID().uuidString)")!
    let vault = MemoryVault()
    var book = AccountBook(defaults: defaults, vault: vault)
    let a = book.add(ServerConfig(url: URL(string: "https://one.example")!, token: "tok-a"))
    let b = book.add(ServerConfig(url: URL(string: "http://127.0.0.1:7944")!, token: "tok-b"))
    #expect(book.accounts.count == 2 && book.activeId == b)
    // No token is written to the defaults; each lives in the vault under its account.
    let saved = String(data: defaults.data(forKey: AccountBook.key) ?? Data(), encoding: .utf8) ?? ""
    #expect(!saved.contains("tok-a") && !saved.contains("tok-b"))
    #expect(vault.token(for: a) == "tok-a")
    // Switching hands back the stored token: no sign-in.
    #expect(book.activate(a)?.token == "tok-a")
    // Who and which workspace, once known; a second sign-in of the same person on the same
    // server replaces the token instead of adding a row.
    book.identify(a, userId: "u1", name: "Ada", email: "ada@one.example", workspace: "One", logoUrl: nil)
    let again = book.add(ServerConfig(url: URL(string: "https://one.example")!, token: "tok-a2"))
    book.identify(again, userId: "u1", name: "Ada", email: "ada@one.example", workspace: "One", logoUrl: nil)
    #expect(book.accounts.count == 2)
    #expect(book.active?.token(in: vault) == "tok-a2")
    #expect(book.accounts.first { $0.url.host == "one.example" }?.workspaceName == "One")
    // It survives a restart.
    let reopened = AccountBook(defaults: defaults, vault: vault)
    #expect(reopened.accounts.count == 2 && reopened.activeId == book.activeId)
    // Signing out of one forgets its token and moves to the other.
    let next = book.remove(book.activeId!)
    #expect(next?.token == "tok-b" && book.accounts.count == 1 && vault.token(for: a) == nil)
}

@Test func anOlderSingleServerSettingBecomesTheFirstAccount() throws {
    let defaults = UserDefaults(suiteName: "tangent-tests-\(UUID().uuidString)")!
    let old = ServerConfig(url: URL(string: "https://old.example")!, token: "legacy")
    defaults.set(try JSONEncoder().encode(old), forKey: "tangent.server")
    let vault = MemoryVault()
    let book = AccountBook(defaults: defaults, vault: vault)
    #expect(book.accounts.count == 1 && book.activeConfig == old)
    #expect(defaults.data(forKey: "tangent.server") == nil, "the token no longer sits in the defaults")
}

@Test func theSwitcherListsWorkspacesWithTheActiveOneMarked() {
    let defaults = UserDefaults(suiteName: "tangent-tests-\(UUID().uuidString)")!
    var book = AccountBook(defaults: defaults, vault: MemoryVault())
    let a = book.add(ServerConfig(url: URL(string: "https://one.example")!, token: "a"))
    book.identify(a, userId: "u1", name: "Ada", email: "ada@one.example", workspace: "One", logoUrl: nil)
    let b = book.add(ServerConfig(url: URL(string: "https://two.example")!, token: "b"))
    let rows = book.switcherRows
    #expect(rows.map(\.title) == ["One", "two.example"])
    #expect(rows.first { $0.id == b }?.active == true)
    #expect(rows.first { $0.id == a }?.subtitle == "ada@one.example")
    #expect(Shortcuts.chord(.openWorkspace)?.keys == ["O", "W"])
}
