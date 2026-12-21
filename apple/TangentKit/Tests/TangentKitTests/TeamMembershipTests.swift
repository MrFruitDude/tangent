import Foundation
import Testing
@testable import TangentKit

/// Tom owns TNG; Mia and Gus (a guest) are in it. Nia is in no team. SEC is private (only Pia),
/// OPS is invite-only, OLD is retired and GONE is in Recently deleted.
@MainActor
private func fixture(me: String) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [
            ["id": "adam", "name": "Adam Admin", "email": "adam@x.com", "role": "admin", "active": true],
            ["id": "tom", "name": "Tom Owner", "email": "tom@x.com", "role": "member", "active": true],
            ["id": "mia", "name": "Mia Member", "email": "mia@x.com", "role": "member", "active": true],
            ["id": "gus", "name": "Gus Guest", "email": "gus@x.com", "role": "guest", "active": true],
            ["id": "nia", "name": "Nia New", "email": "nia@x.com", "role": "member", "active": true],
            ["id": "pia", "name": "Pia Private", "email": "pia@x.com", "role": "member", "active": true],
        ],
        "teams": [
            ["id": "tng", "key": "TNG", "name": "Tangent", "issue_seq": 0],
            ["id": "sec", "key": "SEC", "name": "Secret", "issue_seq": 0, "private": true],
            ["id": "ops", "key": "OPS", "name": "Ops", "issue_seq": 0, "join_policy": "invite"],
            ["id": "old", "key": "OLD", "name": "Old", "issue_seq": 0, "retired_at": "2026-11-01T00:00:00.000Z"],
            ["id": "gone", "key": "GON", "name": "Gone", "issue_seq": 0, "deleted_at": "2026-12-01T00:00:00.000Z"],
        ],
        "team_members": [
            ["id": "m-tom", "team_id": "tng", "user_id": "tom", "role": "owner", "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "m-mia", "team_id": "tng", "user_id": "mia", "role": "member", "created_at": "2026-03-01T00:00:00.000Z"],
            ["id": "m-gus", "team_id": "tng", "user_id": "gus", "role": "member", "created_at": "2026-02-01T00:00:00.000Z"],
            ["id": "m-pia", "team_id": "sec", "user_id": "pia", "role": "owner", "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "m-tom-old", "team_id": "old", "user_id": "tom", "role": "owner", "created_at": "2026-01-01T00:00:00.000Z"],
        ],
        "workflow_states": [
            ["id": "s-todo", "team_id": "tng", "name": "Todo", "type": "unstarted", "position": 0],
            ["id": "s-cancel", "team_id": "tng", "name": "Canceled", "type": "canceled", "position": 1],
        ],
        "issues": [
            ["id": "i1", "team_id": "tng", "number": 1, "title": "Open", "state_id": "s-todo"],
            ["id": "i2", "team_id": "tng", "number": 2, "title": "Done", "state_id": "s-cancel"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func teamRowsCarryOwnerSettingsAndMembershipsTheirRole() throws {
    let ws = try fixture(me: "tom")
    #expect(ws.teams["ops"]?.joinPolicy == "invite" && ws.teams["tng"]?.joinPolicy == "open")
    #expect(ws.teams["old"]?.retiredAt != nil && ws.teams["old"]?.isActive == false)
    #expect(ws.teams["gone"]?.deletedAt != nil)
    #expect(ws.teamMembers["m-tom"]?.isOwner == true && ws.teamMembers["m-mia"]?.isOwner == false)
}

@MainActor @Test func whoMayJoinAddRemoveAndConfigure() throws {
    let tom = try fixture(me: "tom"), mia = try fixture(me: "mia"), nia = try fixture(me: "nia")
    let adam = try fixture(me: "adam"), gus = try fixture(me: "gus")
    let t = { (ws: Workspace, id: String) in ws.teams[id]! }
    // Owners and admins manage; members do not.
    #expect(TeamRules.manages(tom, team: "tng") && TeamRules.manages(adam, team: "tng") && !TeamRules.manages(mia, team: "tng"))
    // Joining: open teams for members, invite-only only for managers, private only for admins
    // (after a warning), never for guests, retired or deleted teams.
    #expect(TeamRules.mayJoin(nia, team: t(nia, "tng")))
    #expect(!TeamRules.mayJoin(nia, team: t(nia, "ops")) && TeamRules.mayJoin(adam, team: t(adam, "ops")))
    #expect(!TeamRules.mayJoin(nia, team: t(nia, "sec")) && TeamRules.mayJoin(adam, team: t(adam, "sec")))
    #expect(TeamRules.joinNeedsWarning(adam, team: t(adam, "sec")) && !TeamRules.joinNeedsWarning(adam, team: t(adam, "tng")))
    #expect(!TeamRules.mayJoin(gus, team: t(gus, "ops")) && !TeamRules.mayJoin(nia, team: t(nia, "old")))
    #expect(!TeamRules.mayJoin(mia, team: t(mia, "tng")), "already a member")
    // Adding and removing others: managers, or members when the team lets them.
    #expect(TeamRules.mayAddOthers(tom, team: t(tom, "tng")) && !TeamRules.mayAddOthers(mia, team: t(mia, "tng")))
    var open = t(mia, "tng"); open.membersManage = true
    #expect(TeamRules.mayAddOthers(mia, team: open))
    #expect(TeamRules.mayRemove(mia, team: open, member: mia.teamMembers["m-gus"]!))
    #expect(!TeamRules.mayRemove(mia, team: open, member: mia.teamMembers["m-tom"]!), "members never remove owners")
    #expect(TeamRules.mayRemove(mia, team: t(mia, "tng"), member: mia.teamMembers["m-mia"]!), "anyone leaves")
    // Owner-only configuration.
    var locked = t(mia, "tng"); locked.ownerOnlyConfig = true
    #expect(!TeamRules.mayConfigure(mia, team: locked) && TeamRules.mayConfigure(tom, team: locked))
    #expect(TeamRules.mayConfigure(mia, team: t(mia, "tng")) && !TeamRules.mayConfigure(tom, team: t(tom, "old")))
}

@MainActor @Test func sidebarDirectoryRetiredAndRecentlyDeletedLists() throws {
    let tom = try fixture(me: "tom")
    #expect(TeamRules.sidebarTeams(tom).map(\.id) == ["tng"], "retired teams leave the sidebar")
    #expect(TeamRules.directory(tom).map(\.id) == ["tng", "ops", "sec"], "member teams first, then by name")
    #expect(TeamRules.retired(tom).map(\.id) == ["old"])
    #expect(TeamRules.recentlyDeleted(tom).map(\.id) == ["gone"])
    #expect(TeamRules.purgeDate(tom.teams["gone"]!) == Dates.parse("2026-12-31T00:00:00.000Z"))
    // Browsing a team I am not in shows it apart; my own teams are already listed.
    #expect(TeamRules.browsing(tom, teamId: "ops")?.id == "ops")
    #expect(TeamRules.browsing(tom, teamId: "tng") == nil && TeamRules.browsing(tom, teamId: nil) == nil)
}

@MainActor @Test func memberListSortsFiltersAndPicksBulkTargets() throws {
    let ws = try fixture(me: "tom")
    #expect(TeamRules.memberRows(ws, team: "tng").map(\.name) == ["Gus Guest", "Mia Member", "Tom Owner"])
    #expect(TeamRules.memberRows(ws, team: "tng", sort: .role).map(\.userId) == ["tom", "mia", "gus"])
    #expect(TeamRules.memberRows(ws, team: "tng", sort: .joined).map(\.userId) == ["tom", "gus", "mia"])
    #expect(TeamRules.memberRows(ws, team: "tng", types: [.guest]).map(\.userId) == ["gus"])
    #expect(TeamRules.memberRows(ws, team: "tng", types: [.owner, .member]).map(\.userId) == ["mia", "tom"])
    #expect(TeamRules.memberRows(ws, team: "tng", search: "MIA@").map(\.userId) == ["mia"])
    #expect(TeamRules.memberRows(ws, team: "tng").first { $0.isMe }?.userId == "tom")
    let team = ws.teams["tng"]!
    let all: Set<String> = ["m-tom", "m-mia", "m-gus"]
    #expect(TeamRules.bulkTargets(ws, team: team, ids: all, action: .promote).map(\.id) == ["m-mia"], "guests never own")
    #expect(TeamRules.bulkTargets(ws, team: team, ids: all, action: .demote).map(\.id) == ["m-tom"])
    #expect(TeamRules.bulkTargets(ws, team: team, ids: all, action: .remove).count == 3)
}

@MainActor @Test func membershipWritesGoOutAsOneBatch() throws {
    let ws = try fixture(me: "adam")
    let before = ws.store.outbox().count
    // Bulk add: two teams × three people, skipping who is already in.
    #expect(ws.addMembers(["mia", "nia", "pia"], to: ["tng", "ops"]) == 5)
    let added = ws.store.outbox().dropFirst(before)
    #expect(added.count == 5 && added.allSatisfy { $0.entity == "team_members" && $0.kind == "create" && $0.data["created_at"] == nil })
    #expect(ws.membership(team: "ops", user: "nia") != nil)
    ws.setTeamRole(["m-mia", "m-tom"], owner: true)
    #expect(ws.store.outbox().last?.data == ["role": "owner"] && ws.teamMembers["m-mia"]?.isOwner == true)
    ws.removeMemberships(["m-gus"])
    #expect(ws.teamMembers["m-gus"] == nil)
    ws.joinTeam("sec")
    #expect(ws.membership(team: "sec", user: "adam") != nil)
    ws.leaveTeam("sec")
    #expect(ws.membership(team: "sec", user: "adam") == nil)
    // Retiring needs open work resolved: cancel it, then retire; deleting and restoring.
    #expect(TeamRules.openIssues(ws, team: "tng").map(\.id) == ["i1"])
    ws.cancelOpenIssues(team: "tng")
    #expect(TeamRules.openIssues(ws, team: "tng").isEmpty)
    ws.setTeamRetired("tng", true)
    #expect(ws.teams["tng"]?.retiredAt != nil)
    ws.setTeamRetired("tng", false)
    ws.setTeamDeleted("tng", true)
    #expect(TeamRules.recentlyDeleted(ws).map(\.id).contains("tng"))
    ws.setTeamDeleted("tng", false)
    #expect(ws.teams["tng"]?.isActive == true)
}
