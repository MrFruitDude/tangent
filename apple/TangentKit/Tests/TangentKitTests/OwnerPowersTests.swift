import Foundation
import Testing
@testable import TangentKit

// Wave 28 (admin-roles): owner-only powers (MEM-07), guests kept to their Account settings
// (MEM-13), and the member profile shown for suspended people (MEM-04).

private func person(_ id: String, role: String, active: Bool = true, departed: String? = nil) -> User {
    var row: Row = ["id": .string(id), "name": .string(id.capitalized), "role": .string(role), "active": .bool(active), "kind": "person"]
    if let departed { row["departed_at"] = .string(departed) }
    return User(row: row)!
}

private let owner = person("olga", role: "owner")
private let admin = person("adam", role: "admin")
private let member = person("mia", role: "member")
private let guest = person("gus", role: "guest")

@Test func onlyOwnersHoldBillingAndWorkspaceExports() {
    #expect(MemberRules.holdsBilling(owner))
    #expect(!MemberRules.holdsBilling(admin) && !MemberRules.holdsBilling(member) && !MemberRules.holdsBilling(guest) && !MemberRules.holdsBilling(nil))
    #expect(MemberRules.exportsWorkspace(owner))
    #expect(!MemberRules.exportsWorkspace(admin) && !MemberRules.exportsWorkspace(member) && !MemberRules.exportsWorkspace(guest))
    // A suspended owner holds nothing.
    #expect(!MemberRules.holdsBilling(person("x", role: "owner", active: false)))
}

@Test func issueViewExportsGoUpTo2000OnlyForOwners() {
    #expect(ExportRole(owner) == .owner && ExportRole(admin) == .admin && ExportRole(member) == .member && ExportRole(guest) == .guest)
    #expect(ExportKind.issues.cap(.owner) == 2000)
    #expect(ExportKind.issues.cap(.admin) == 250, "admins export views like members; owners get 2,000")
    #expect(ExportKind.projects.cap(.admin) == nil && ExportKind.projects.cap(.owner) == nil && ExportKind.projects.cap(.member) == 200)
}

@Test func guestsOpenOnlyTheirAccountSettings() {
    for page in ["preferences", "account", "notifications", "codeReviews", "security", "agentPersonal"] {
        #expect(MemberRules.maySeeSettings(page, me: guest), "\(page)")
    }
    for page in ["teams", "team", "labels", "projects", "templates", "emoji", "agent", "workspace", "integrations", "imports", "auditLog"] {
        #expect(!MemberRules.maySeeSettings(page, me: guest), "\(page)")
        #expect(MemberRules.maySeeSettings(page, me: member), "\(page)")
    }
    // Members is open to guests only as "Who are the admins?".
    #expect(MemberRules.maySeeSettings("members", me: guest))
    #expect(!MemberRules.seesFullMemberList(guest) && MemberRules.seesFullMemberList(member) && MemberRules.seesFullMemberList(admin))
    #expect(MemberRules.settingsHome(guest) == "preferences" && MemberRules.settingsHome(member) == "preferences")
}

@Test func profilesNameTheStateOfSuspendedAndDepartedPeople() {
    #expect(MemberRules.profileBadge(person("s", role: "member", active: false)) == "Suspended")
    #expect(MemberRules.profileBadge(person("d", role: "member", active: false, departed: "2026-12-01T00:00:00.000Z")) == "Departed")
    #expect(MemberRules.profileBadge(member) == nil)
    #expect(MemberRules.profileBadge(guest) == "Guest")
}

@Test func billingAuditEventsReadAsSentences() throws {
    let json = """
    {"events":[{"id":9,"type":"billing.limit_overrides_changed","actor":{"id":"o"},"data":{"scope":"person","count":2,"limit_micros":50000,"clear":false},"created_at":"2026-12-10T10:00:00.000Z"},
      {"id":8,"type":"billing.limits_changed","actor":{"id":"o"},"ip":"198.51.100.9","country":"DE","data":{"workspace_micros":{"from":null,"to":7000000},"reset":{"from":{},"to":{}}},"created_at":"2026-12-10T09:00:00.000Z"}],"next":null}
    """
    let page = try JSONDecoder().decode(MemberAdminAPI.AuditPage.self, from: Data(json.utf8))
    #expect(MemberAdminAPI.describe(page.events[0], users: [:]) == "Set the spend limit of 2 people")
    #expect(MemberAdminAPI.describe(page.events[1], users: [:]) == "Changed the reset schedule, the workspace spend limit")
}
