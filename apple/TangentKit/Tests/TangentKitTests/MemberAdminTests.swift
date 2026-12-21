import Foundation
import Testing
@testable import TangentKit

private func user(_ id: String, _ name: String, role: String, active: Bool = true, departed: String? = nil, kind: String = "person") -> User {
    var row: Row = ["id": .string(id), "name": .string(name), "role": .string(role), "active": .bool(active), "kind": .string(kind)]
    if let departed { row["departed_at"] = .string(departed) }
    return User(row: row)!
}

private let people = [
    user("o", "Olga", role: "owner"),
    user("a", "Adam", role: "admin"),
    user("m", "Mia", role: "member"),
    user("g", "Gus", role: "guest"),
    user("s", "Sam", role: "member", active: false),
    user("d", "Dora", role: "member", active: false, departed: "2026-12-01T00:00:00.000Z"),
    user("bot", "GitHub", role: "member", kind: "system"),
]
private let invites = [Membership.PendingInvite(id: "i1", email: "new@example.com", role: "guest")]

@Test func rolesAndStatesComeFromTheUserRow() {
    #expect(people[0].isOwner && people[0].isAdmin)
    #expect(people[1].isAdmin && !people[1].isOwner)
    #expect(!people[2].isAdmin && people[3].isGuest)
    #expect(people.map(\.memberState) == [.active, .active, .active, .active, .suspended, .departed, .active])
    let team = Team(row: ["id": "t", "key": "SEC", "name": "Secret", "private": .number(1)])!
    #expect(team.isPrivate)
}

@Test func memberListShowsActiveSuspendedPendingAndDepartedAndFilters() {
    let all = MemberRules.rows(users: people, invites: invites, teams: ["m": ["TNG"]], meId: "a")
    #expect(all.map(\.name) == ["Adam", "Gus", "Mia", "Olga", "Sam", "new@example.com", "Dora"], "state order, then name; no integration actors")
    #expect(all.first { $0.id == "a" }?.isMe == true)
    #expect(all.first { $0.id == "m" }?.teams == ["TNG"])
    #expect(MemberRules.rows(users: people, invites: invites, teams: [:], meId: nil, states: [.suspended, .departed]).map(\.id) == ["s", "d"])
    #expect(MemberRules.rows(users: people, invites: invites, teams: [:], meId: nil, roles: ["guest"]).map(\.id) == ["g", "invite:i1"])
    #expect(MemberRules.rows(users: people, invites: invites, teams: [:], meId: nil, search: "OLG").map(\.id) == ["o"])
}

@Test func onlyAdminsChangeRolesAndOnlyOwnersTouchOwners() {
    let rows = MemberRules.rows(users: people, invites: invites, teams: [:], meId: nil)
    let row = { (id: String) in rows.first { $0.id == id }! }
    let (owner, admin, member) = (people[0], people[1], people[2])
    #expect(MemberRules.canChange(actor: admin, target: row("m")))
    #expect(!MemberRules.canChange(actor: admin, target: row("o")), "admins cannot change owners")
    #expect(!MemberRules.canChange(actor: admin, target: row("m"), to: "owner"), "admins cannot make owners")
    #expect(MemberRules.canChange(actor: owner, target: row("a"), to: "owner"))
    #expect(!MemberRules.canChange(actor: member, target: row("g")), "members cannot open administration")
    #expect(!MemberRules.canChange(actor: owner, target: row("invite:i1")))
    #expect(MemberRules.assignableRoles(actor: admin) == [.admin, .member, .guest])
    #expect(MemberRules.assignableRoles(actor: owner) == [.owner, .admin, .member, .guest])
    #expect(MemberRules.assignableRoles(actor: member).isEmpty)
}

@Test func guardsKeepAnOwnerAndAnAdmin() {
    let rows = MemberRules.rows(users: people, invites: [], teams: [:], meId: nil)
    #expect(MemberRules.leavesNoOne(rows, changing: ["o"], role: "admin", active: nil) == "The workspace needs at least one active owner.")
    #expect(MemberRules.leavesNoOne(rows, changing: ["a"], role: nil, active: false) == nil)
    #expect(MemberRules.leavesNoOne(rows, changing: ["m", "g"], role: "admin", active: nil) == nil)
    let noOwner = rows.filter { $0.id != "o" }
    #expect(MemberRules.leavesNoOne(noOwner, changing: ["a"], role: "member", active: nil) == "The workspace needs at least one active admin.")
}

@Test func adminsListPutsOwnersFirst() {
    #expect(MemberRules.admins(people).map(\.id) == ["o", "a"])
}

@Test func auditEventsDecodeAndDescribe() throws {
    let json = """
    {"events":[{"id":7,"type":"member.role_changed","actor":{"id":"a","name":"Adam","email":"adam@example.com"},"ip":"203.0.113.7","country":"CH",
      "target":{"type":"user","id":"m"},"data":{"from":"member","to":"admin"},"created_at":"2026-12-08T10:00:00.000Z"}],"next":null}
    """
    let page = try JSONDecoder().decode(MemberAdminAPI.AuditPage.self, from: Data(json.utf8))
    #expect(page.events.count == 1 && page.next == nil)
    let users = Dictionary(uniqueKeysWithValues: people.map { ($0.id, $0) })
    #expect(MemberAdminAPI.describe(page.events[0], users: users) == "Mia's role: member → admin")
    #expect(page.events[0].country == "CH")
}

private func perms(_ json: String) -> MemberAdminAPI.Permissions {
    try! JSONDecoder().decode(MemberAdminAPI.Permissions.self, from: Data(json.utf8))
}

@Test func workspacePermissionsGateTeamCreationInvitesAndIntegrations() {
    let (owner, admin, member, guest, suspended) = (people[0], people[1], people[2], people[3], people[4])
    // Before the server answers: the defaults (members create teams, admins invite).
    #expect(MemberRules.may("create_teams", me: member, permissions: nil))
    #expect(!MemberRules.may("invite", me: member, permissions: nil) && MemberRules.may("invite", me: admin, permissions: nil))
    #expect(!MemberRules.may("create_teams", me: guest, permissions: nil), "guests never create teams")
    #expect(!MemberRules.may("create_teams", me: suspended, permissions: nil))
    // Admins only (TEAM-11): the server's settings win.
    let adminsOnly = perms("""
    {"permissions":{"invite":"member","create_teams":"admin","manage_integrations":"admin","create_api_keys":"member"},
     "editable":[],"allowed":{},"keys":[]}
    """)
    #expect(!MemberRules.may("create_teams", me: member, permissions: adminsOnly))
    #expect(MemberRules.may("create_teams", me: admin, permissions: adminsOnly) && MemberRules.may("create_teams", me: owner, permissions: adminsOnly))
    #expect(MemberRules.may("invite", me: member, permissions: adminsOnly), "MEM-18: members may invite when the switch is on")
    #expect(!MemberRules.may("manage_integrations", me: member, permissions: adminsOnly))
    // The server's per-person answer, when present, decides.
    let answered = perms(#"{"permissions":{},"editable":[],"allowed":{"create_teams":false},"keys":[]}"#)
    #expect(!MemberRules.may("create_teams", me: owner, permissions: answered))
}

@Test func guestsDoNotSeeWorkspaceWidePages() {
    #expect(MemberRules.seesWorkspaceWide(people[2]) && MemberRules.seesWorkspaceWide(people[0]))
    #expect(!MemberRules.seesWorkspaceWide(people[3]) && !MemberRules.seesWorkspaceWide(nil))
}

@Test func goingPrivateCountsOutsideAssigneesAndSubscribers() {
    let issue = { (id: String, team: String, assignee: String?) -> TangentKit.Issue in
        var row: Row = ["id": .string(id), "team_id": .string(team), "title": "t", "state_id": "s"]
        if let assignee { row["assignee_id"] = .string(assignee) }
        return TangentKit.Issue(row: row)!
    }
    let sub = { (id: String, issue: String, user: String) in IssueSubscription(row: ["id": .string(id), "issue_id": .string(issue), "user_id": .string(user)])! }
    let issues = [issue("1", "OTH", "m"), issue("2", "OTH", "p"), issue("3", "TNG", "m"), issue("4", "OTH", nil)]
    let subs = [sub("a", "1", "m"), sub("b", "1", "p"), sub("c", "3", "m"), sub("d", "4", "x")]
    let r = MemberRules.droppedByPrivacy(team: "OTH", issues: issues, subscriptions: subs, members: ["p"])
    #expect(r.assignees == 1 && r.subscribers == 2)
}
