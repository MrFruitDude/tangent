import Foundation
import Testing
@testable import TangentKit

// The update feed (INBOX-22), private feeds (INBOX-25), schedules (INBOX-24) and digests read
// aloud (INBOX-23, INBOX-26). The rules match server/src/pulse.rs.

@MainActor
private func pulseFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "mia"
    ws.replaceAll(entities: [
        "users": [["id": "mia", "name": "Mia Park", "role": "member", "active": true],
                  ["id": "adam", "name": "Adam Fox", "role": "admin", "active": true],
                  ["id": "olga", "name": "Olga Berg", "role": "owner", "active": true]],
        "teams": [["id": "tng", "key": "TNG", "name": "Tangent"], ["id": "app", "key": "APP", "name": "Apps"]],
        "projects": [
            ["id": "sync", "name": "Sync", "status": "started", "team_ids": ["tng"], "member_ids": ["mia"]],
            ["id": "billing", "name": "Billing", "status": "started", "team_ids": ["tng"]],
            ["id": "mac", "name": "Mac app", "status": "started", "team_ids": ["app"]],
            ["id": "gone", "name": "Gone", "status": "started", "team_ids": ["tng"], "deleted_at": "2026-12-01T00:00:00.000Z"],
        ],
        "initiatives": [
            ["id": "grow", "name": "Grow", "status": "active", "owner_id": "olga", "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "apps", "name": "Apps", "status": "active", "owner_id": "olga", "parent_id": "grow", "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "initiative_parents": [["id": "e1", "initiative_id": "apps", "parent_id": "grow", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"]],
        "initiative_projects": [["id": "l1", "initiative_id": "grow", "project_id": "billing", "sort_order": 1],
                                ["id": "l2", "initiative_id": "apps", "project_id": "mac", "sort_order": 1]],
        "project_updates": [
            ["id": "u-sync", "project_id": "sync", "user_id": "adam", "health": "on_track", "body": "Fine", "created_at": "2026-12-08T10:00:00.000Z"],
            ["id": "u-billing", "project_id": "billing", "user_id": "adam", "health": "at_risk", "body": "Slipping", "created_at": "2026-12-08T11:00:00.000Z"],
            ["id": "u-mac", "project_id": "mac", "user_id": "adam", "health": "off_track", "body": "Behind", "created_at": "2026-12-08T12:00:00.000Z"],
            ["id": "u-gone", "project_id": "gone", "user_id": "adam", "health": "on_track", "body": "x", "created_at": "2026-12-08T13:00:00.000Z"],
        ],
        "initiative_updates": [["id": "i-grow", "initiative_id": "grow", "user_id": "olga", "health": "on_track", "body": "Good", "created_at": "2026-12-08T14:00:00.000Z"]],
        "reactions": [["id": "r1", "emoji": "🎉", "user_id": "olga", "project_update_id": "u-sync", "created_at": "2026-12-08T15:00:00.000Z"]],
        "comments": [["id": "c1", "project_update_id": "u-mac", "user_id": "olga", "body": "Help?", "created_at": "2026-12-08T15:00:00.000Z"]],
    ], seq: 10)
    return ws
}

private let now = ISO8601DateFormatter().date(from: "2026-12-09T09:00:00Z")!

@MainActor @Test func theFeedHasForMePopularAndRecent() throws {
    let ws = try pulseFixture()
    #expect(ws.pulseFeed(.recent, now: now).map(\.id) == ["i:i-grow", "p:u-mac", "p:u-billing", "p:u-sync"], "newest first; deleted projects drop out")
    #expect(ws.pulseFeed(.forMe, now: now).map(\.id) == ["p:u-sync"], "Mia is a member of Sync only")
    #expect(ws.pulseFeed(.popular, now: now).map(\.id) == ["p:u-mac", "p:u-sync", "i:i-grow", "p:u-billing"], "a comment outweighs a reaction")
    // Olga owns Grow, which rolls up Billing and, through Apps, the Mac app.
    let f = ws.pulseFollows("olga")
    #expect(f.projects == ["billing", "mac"] && f.initiatives == ["grow", "apps"])
    // Subscribing in the feed's menu: a team, then an initiative.
    ws.togglePulseSubscription(team: "tng")
    #expect(ws.pulseFeed(.forMe, now: now).map(\.id) == ["p:u-billing", "p:u-sync"])
    ws.togglePulseSubscription(team: "tng")
    ws.togglePulseSubscription(initiative: "apps")
    #expect(ws.pulseFeed(.forMe, now: now).map(\.id) == ["p:u-mac", "p:u-sync"])
    // Popular forgets what is older than 30 days.
    #expect(ws.pulseFeed(.popular, now: now.addingTimeInterval(31 * 86_400)).isEmpty)
}

@MainActor @Test func customFeedsArePrivateFiltersInMyOwnPreference() throws {
    let ws = try pulseFixture()
    let risky = ws.addPulseFeed(name: "At risk", filter: PulseFilter(health: ["at_risk", "off_track"]))
    let apps = ws.addPulseFeed(name: "Apps team", filter: PulseFilter(teams: ["app"]))
    let grow = ws.addPulseFeed(name: "Grow", filter: PulseFilter(kinds: ["initiative"]))
    #expect(ws.pulseFeed(.recent, feed: risky, now: now).map(\.id) == ["p:u-mac", "p:u-billing"])
    #expect(ws.pulseFeed(.recent, feed: apps, now: now).map(\.id) == ["p:u-mac"], "Grow's own project is in TNG, not APP")
    let core = ws.addPulseFeed(name: "Core", filter: PulseFilter(kinds: ["initiative"], teams: ["tng"]))
    #expect(ws.pulseFeed(.recent, feed: core, now: now).map(\.id) == ["i:i-grow"], "an initiative counts for the teams of its projects")
    #expect(ws.pulseFeed(.recent, feed: grow, now: now).map(\.id) == ["i:i-grow"])
    #expect(ws.pulsePrefs.feeds.map(\.name) == ["At risk", "Apps team", "Grow", "Core"])
    // Stored as my own user_preferences row, key "pulse": the server never sends it to anyone else.
    let row = try #require(ws.userPreferences.values.first { $0.key == Workspace.pulseKey })
    #expect(row.userId == "mia")
    ws.removePulseFeed(apps)
    #expect(ws.pulsePrefs.feeds.map(\.id) == [risky, grow, core])
}

@MainActor @Test func myScheduleOverridesTheWorkspaceDefault() throws {
    let ws = try pulseFixture()
    let weekly = PulseSettings(enabled: true, schedule: .weekly)
    #expect(ws.effectivePulseSchedule(workspace: weekly) == .weekly)
    ws.updatePulsePrefs { $0.schedule = .daily }
    #expect(ws.effectivePulseSchedule(workspace: weekly) == .daily)
    #expect(ws.effectivePulseSchedule(workspace: PulseSettings(enabled: true, schedule: .never)) == .daily)
    ws.updatePulsePrefs { $0.schedule = nil }
    #expect(ws.effectivePulseSchedule(workspace: PulseSettings(enabled: true, schedule: .never)) == .never)
    // A reset is written as null, so the server falls back to the workspace too.
    let value = try #require(ws.userPreferences.values.first { $0.key == Workspace.pulseKey }?.value.object)
    #expect(value["schedule"] == .null)
    ws.notePulseTimeZone(TimeZone(identifier: "Europe/Zurich")!)
    #expect(ws.pulsePrefs.timezone == "Europe/Zurich")
}

@MainActor @Test func aDigestReadsBackAndIsNarrated() throws {
    let ws = try pulseFixture()
    let n = try #require(InboxNotification(row: [
        "id": "n1", "user_id": "mia", "kind": "pulse_digest", "created_at": "2027-01-04T05:00:00.000Z",
        "data": ["schedule": "weekly", "local_date": "2027-01-04", "timezone": "Europe/Zurich",
                 "from": "2026-12-28T05:00:00.000Z", "to": "2027-01-04T05:00:00.000Z",
                 "items": [["kind": "project", "update_id": "u-billing", "target_id": "billing", "target_name": "Billing", "user_id": "adam", "health": "at_risk", "excerpt": "Slipping a week."],
                           ["kind": "initiative", "update_id": "i-grow", "target_id": "grow", "target_name": "Grow", "user_id": "olga", "health": "on_track", "excerpt": "Good."]]],
    ]))
    #expect(n.kind == .pulseDigest && n.kind.title == "Update summary")
    let d = try #require(PulseDigest(n))
    #expect(d.title == "Weekly update summary" && d.dateTitle == "Monday, January 4")
    #expect(d.items.map(\.targetName) == ["Billing", "Grow"])
    #expect(d.tally.map { "\($0.0.rawValue):\($0.1)" } == ["on_track:1", "at_risk:1"])
    #expect(ws.pulseNarration(d) == """
    Your weekly update summary for Monday, January 4. 2 updates.
    1 on track, 1 at risk.
    Billing, project, at risk, from Adam Fox. Slipping a week.
    Grow, initiative, on track, from Olga Berg. Good.
    """)
}

@MainActor @Test func theSidebarBadgeCountsNewUpdatesForMe() throws {
    let ws = try pulseFixture()
    #expect(ws.pulseBadge() == 1)
    ws.markPulseSeen(now: now)
    #expect(ws.pulseBadge() == 0)
    ws.updatePulsePrefs { $0.sidebar = .badged }
    #expect(ws.pulsePrefs.sidebar == .badged)
}
