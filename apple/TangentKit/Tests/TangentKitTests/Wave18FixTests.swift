import Foundation
import Testing
@testable import TangentKit

// Wave 18 verifier fixes: the member count of a restricted sub-team, a private team
// automation's default reach into its sub-teams, the initiatives switch in the update feed, and
// the summary time zone the apps no longer overwrite.

/// Nina is in the private team SEC. Its sub-teams: RED (restricted; she finds it, without its
/// members), BLU (kept private) and GRN under RED (restricted).
@MainActor
private func subTeamFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "nina", "name": "Nina", "role": "member", "active": true]],
        "teams": [["id": "sec", "key": "SEC", "name": "Security", "private": true, "member_count": 3],
                  ["id": "red", "key": "RED", "name": "Red team", "private": true, "parent_team_id": "sec", "subteam_access": "restricted", "member_count": 2],
                  ["id": "blu", "key": "BLU", "name": "Blue team", "private": true, "parent_team_id": "sec", "subteam_access": "private", "member_count": 1],
                  ["id": "grn", "key": "GRN", "name": "Green team", "private": true, "parent_team_id": "red", "subteam_access": "restricted", "member_count": 1]],
        "team_members": [["id": "m1", "team_id": "sec", "user_id": "nina", "role": "member"],
                         ["id": "m2", "team_id": "sec", "user_id": "o1", "role": "owner"],
                         ["id": "m3", "team_id": "sec", "user_id": "o2", "role": "member"]],
    ], seq: 1)
    ws.meId = "nina"
    return ws
}

@MainActor
@Test func aRestrictedSubTeamShowsItsMemberCountWithoutItsMembers() throws {
    let ws = try subTeamFixture()
    let red = try #require(ws.teams["red"])
    #expect(red.memberCount == 2)
    #expect(ws.teamMembers.values.filter { $0.teamId == "red" }.isEmpty, "who is in it isn't in my replica")
    #expect(TeamRules.memberCount(ws, team: red) == 2, "before: the directory counted my replica's rows and said 0 members")
    // Where I have the members, they count (they change before the server's number arrives).
    #expect(TeamRules.memberCount(ws, team: try #require(ws.teams["sec"])) == 3)
}

@MainActor
@Test func aPrivateTeamsAutomationReachesItsRestrictedSubTeamsByDefault() throws {
    let ws = try subTeamFixture()
    #expect(AutomationAccessRules.defaultTeams(ws, teamId: "sec") == ["sec", "grn", "red"], "restricted sub-teams, at any depth; not BLU")
    #expect(AutomationAccessRules.defaultTitle(ws, teamId: "sec") == "Security and its sub-teams (private team)")
    #expect(AutomationAccessRules.defaultTeams(ws, teamId: "blu") == ["blu"])
    #expect(AutomationAccessRules.defaultTitle(ws, teamId: "blu") == "Blue team only (private team)")
}

@MainActor
@Test func theInitiativesSwitchKeepsInitiativeUpdatesOutOfTheFeed() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "mia", "name": "Mia", "role": "member", "active": true]],
        "projects": [["id": "sync", "name": "Sync", "status": "started", "member_ids": ["mia"]]],
        "initiatives": [["id": "grow", "name": "Grow", "status": "active", "owner_id": "mia", "created_at": "2026-12-01T00:00:00.000Z"]],
        "project_updates": [["id": "u1", "project_id": "sync", "user_id": "adam", "health": "on_track", "body": "Fine", "created_at": "2026-12-08T10:00:00.000Z"]],
        "initiative_updates": [["id": "i1", "initiative_id": "grow", "user_id": "adam", "health": "on_track", "body": "Good", "created_at": "2026-12-08T11:00:00.000Z"]],
    ], seq: 1)
    ws.meId = "mia"
    #expect(ws.allPulseUpdates.map(\.id) == ["i:i1", "p:u1"])
    ws.initiativesEnabled = false
    #expect(ws.allPulseUpdates.map(\.id) == ["p:u1"])
    #expect(ws.pulseFeed(.forMe).map(\.id) == ["p:u1"])
    #expect(ws.pulseBadge() == 1, "the badge counts the same list")
}

@MainActor
@Test func openingTheFeedRecordsTheDevicesZoneOnlyUntilIChooseOne() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: ["users": [["id": "mia", "name": "Mia", "role": "member", "active": true]]], seq: 1)
    ws.meId = "mia"
    let zurich = try #require(TimeZone(identifier: "Europe/Zurich")), tokyo = try #require(TimeZone(identifier: "Asia/Tokyo"))
    // No zone yet: the device's.
    ws.notePulseTimeZone(zurich)
    #expect(ws.pulsePrefs.timezone == "Europe/Zurich" && ws.pulsePrefs.timezoneIsAutomatic)
    // Still automatic: travelling follows the device.
    ws.notePulseTimeZone(tokyo)
    #expect(ws.pulsePrefs.timezone == "Asia/Tokyo")
    // I choose New York: opening the page on a Mac in Zurich keeps it.
    ws.setPulseTimeZone("America/New_York")
    #expect(!ws.pulsePrefs.timezoneIsAutomatic)
    ws.notePulseTimeZone(zurich)
    #expect(ws.pulsePrefs.timezone == "America/New_York", "before: the page overwrote it with the device's zone")
    // Back to automatic.
    ws.setPulseTimeZone(nil, device: zurich)
    #expect(ws.pulsePrefs.timezone == "Europe/Zurich" && ws.pulsePrefs.timezoneIsAutomatic)
    ws.notePulseTimeZone(tokyo)
    #expect(ws.pulsePrefs.timezone == "Asia/Tokyo")
}

@Test func runStepsReadAsWordsEvenFromOlderRuns() {
    #expect(AutomationStep.readable("Running reactivate_user", tool: "reactivate_user") == "Reactivate user")
    #expect(AutomationStep.readable("", tool: "web_fetch") == "Web fetch")
    #expect(AutomationStep.readable("Reactivating tom@example.com", tool: "reactivate_user") == "Reactivating tom@example.com", "the server's own label stays")
    #expect(AutomationCodeAccess.write.detail.contains("coding agent") && !AutomationCodeAccess.write.detail.contains("billed"))
}
