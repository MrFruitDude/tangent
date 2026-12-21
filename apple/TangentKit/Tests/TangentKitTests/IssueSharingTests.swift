import Foundation
import Testing
@testable import TangentKit

/// SEC is private (Pia owns it, Max is a member, sharing: owners). TNG is public (Tom owns it,
/// sharing: members). Mia is a member of the workspace in no team; Gia is a guest of no team.
@MainActor
private func fixture(me: String, extra: [String: [Row]] = [:]) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    var entities: [String: [Row]] = [
        "users": [
            ["id": "olga", "name": "Olga Owner", "role": "owner", "active": true, "kind": "person"],
            ["id": "pia", "name": "Pia", "role": "member", "active": true, "kind": "person"],
            ["id": "max", "name": "Max", "role": "member", "active": true, "kind": "person"],
            ["id": "mia", "name": "Mia", "role": "member", "active": true, "kind": "person"],
            ["id": "tom", "name": "Tom", "role": "member", "active": true, "kind": "person"],
            ["id": "gia", "name": "Gia Guest", "role": "guest", "active": true, "kind": "person"],
            ["id": "bot", "name": "Bot", "role": "member", "active": true, "kind": "system"],
        ],
        "teams": [
            ["id": "sec", "key": "SEC", "name": "Security", "private": true, "issue_sharing": "owners"],
            ["id": "tng", "key": "TNG", "name": "Tangent", "issue_sharing": "members", "label_management": "owners",
             "template_management": "members", "view_management": "owners"],
        ],
        "team_members": [
            ["id": "m1", "team_id": "sec", "user_id": "pia", "role": "owner"],
            ["id": "m2", "team_id": "sec", "user_id": "max", "role": "member"],
            ["id": "m3", "team_id": "tng", "user_id": "tom", "role": "owner"],
            ["id": "m4", "team_id": "tng", "user_id": "max", "role": "member"],
        ],
        "issues": [
            ["id": "p", "team_id": "sec", "number": 1, "state_id": "s", "title": "Patch the leak", "project_id": "proj"],
            ["id": "c", "team_id": "sec", "number": 2, "state_id": "s", "title": "Rotate keys", "parent_id": "p"],
            ["id": "t", "team_id": "tng", "number": 1, "state_id": "s", "title": "Login screen"],
        ],
        "issue_shares": [["id": "s1", "issue_id": "p", "user_id": "mia", "created_at": "2026-12-01T00:00:00.000Z"]],
    ]
    for (k, v) in extra { entities[k] = v }
    ws.replaceAll(entities: entities, seq: 1)
    return ws
}

@MainActor @Test func ownersOrMembersShareAsTheTeamAllowsAndNeverTheRecipient() throws {
    let pia = try fixture(me: "pia"), max = try fixture(me: "max"), olga = try fixture(me: "olga")
    let p = { (ws: Workspace) in ws.issues["p"]! }
    let t = { (ws: Workspace) in ws.issues["t"]! }
    // SEC: owners only (admins count as owners); TNG: every member.
    #expect(IssueSharingRules.mayShare(pia, issue: p(pia)) && IssueSharingRules.mayShare(olga, issue: p(olga)))
    #expect(!IssueSharingRules.mayShare(max, issue: p(max)))
    #expect(IssueSharingRules.refusal(max, issue: p(max))?.contains("owners") == true)
    #expect(IssueSharingRules.mayShare(max, issue: t(max)))
    // Off: nobody.
    let off = try fixture(me: "pia", extra: ["teams": [["id": "sec", "key": "SEC", "name": "Security", "private": true]]])
    #expect(!IssueSharingRules.mayShare(off, issue: off.issues["p"]!))
    #expect(IssueSharingRules.refusal(off, issue: off.issues["p"]!)?.contains("doesn't allow") == true)
}

@MainActor @Test func candidatesAreActivePeopleWhoCannotSeeTheTeam() throws {
    let pia = try fixture(me: "pia")
    // A private team: everyone outside it (Mia already has it), guests included, no system users.
    #expect(IssueSharingRules.candidates(pia, issue: pia.issues["p"]!).map(\.id) == ["gia", "olga", "tom"])
    // A public team: only guests outside it.
    #expect(IssueSharingRules.candidates(pia, issue: pia.issues["t"]!).map(\.id) == ["gia"])
}

@MainActor @Test func sharedTreesShowWhoTheyReachAndBatchWrites() throws {
    let pia = try fixture(me: "pia")
    // The sub-issue is shared through its parent.
    #expect(pia.sharedWith("c").map(\.user) == ["mia"] && pia.sharedWith("c").first?.via == "p")
    let n = pia.shareIssue("c", with: ["tom", "gia"])
    #expect(n == 2 && pia.issueShares(of: "c").count == 2)
    #expect(Set(pia.sharedWith("c").map(\.user)) == ["mia", "tom", "gia"])
    #expect(pia.store.outbox().filter { $0.entity == IssueShare.entity }.count == 2)
    #expect(Set(pia.store.outbox().compactMap(\.batch)).count == 1, "one batch")
    #expect(pia.shareIssue("c", with: ["tom"]) == 0, "already shared")
    pia.unshareIssue(pia.issueShares(of: "c").map(\.id))
    #expect(pia.issueShares(of: "c").isEmpty)
}

@MainActor @Test func issuesSharedWithMeHideTheirTeamFromListsAndAreNotEditableConfig() throws {
    let mia = try fixture(me: "mia", extra: [
        "teams": [["id": "sec", "key": "SEC", "name": "Security", "private": true, "shared_only": true],
                  ["id": "tng", "key": "TNG", "name": "Tangent"]],
        "issues": [["id": "p", "team_id": "sec", "number": 1, "state_id": "s", "title": "Patch the leak", "shared_only": true],
                   ["id": "c", "team_id": "sec", "number": 2, "state_id": "s", "title": "Rotate keys", "parent_id": "p", "shared_only": true],
                   ["id": "t", "team_id": "tng", "number": 1, "state_id": "s", "title": "Login screen"]],
        "team_members": [],
    ])
    #expect(mia.sharedWithMeIds == ["c", "p"])
    #expect(mia.identifier(mia.issues["p"]!) == "SEC-1", "the key still names the issue")
    // The team is in no list, can't be configured and its issues can't be shared again.
    #expect(!mia.allTeamsSorted.contains { $0.id == "sec" } && !mia.sortedTeams.contains { $0.id == "sec" })
    #expect(!TeamRules.directory(mia).contains { $0.id == "sec" })
    #expect(!TeamRules.mayEdit(mia, team: mia.teams["sec"]!, area: .labels))
    #expect(!IssueSharingRules.mayShare(mia, issue: mia.issues["p"]!))
    #expect(IssueSharingRules.refusal(mia, issue: mia.issues["p"]!)?.contains("shared with you") == true)
}

@MainActor @Test func eachAreaOfTeamConfigurationHasItsOwnOwnerOnlySetting() throws {
    let max = try fixture(me: "max"), tom = try fixture(me: "tom"), olga = try fixture(me: "olga")
    let tng = { (ws: Workspace) in ws.teams["tng"]! }
    // TNG keeps labels and pinned views with owners, not settings or templates.
    #expect(TeamRules.mayEdit(max, team: tng(max), area: .settings) && TeamRules.mayConfigure(max, team: tng(max)))
    #expect(!TeamRules.mayEdit(max, team: tng(max), area: .labels))
    #expect(TeamRules.mayEdit(max, team: tng(max), area: .templates))
    #expect(!TeamRules.mayEdit(max, team: tng(max), area: .views))
    for ws in [tom, olga] {
        #expect(TeamArea.allCases.allSatisfy { TeamRules.mayEdit(ws, team: tng(ws), area: $0) })
    }
    #expect(TeamArea.settings.value(ownerOnly: true) == .bool(true) && TeamArea.labels.value(ownerOnly: true) == .string("owners"))
}

@MainActor @Test func theInboxNamesAnIssueSharedWithMe() throws {
    let n = InboxNotification(row: ["id": "n1", "user_id": "mia", "actor_id": "pia", "kind": "issue_shared", "issue_id": "p",
                                    "created_at": "2026-12-01T00:00:00.000Z"])
    #expect(n?.kind == .issueShared && n?.kind.title == "Shared an issue with you")
}
