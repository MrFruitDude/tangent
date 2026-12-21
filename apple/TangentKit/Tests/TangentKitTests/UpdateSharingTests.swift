import Foundation
import Testing
@testable import TangentKit

/// A project update and an initiative update, with reactions on both, as the server sends them.
@MainActor
private func sharingFixture(me: String = "u1") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]],
        "projects": [
            ["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "lead_id": "u1",
             "health": "on_track", "last_update_at": "2026-01-18T10:00:00.000Z", "created_at": "2025-12-01T00:00:00.000Z"],
            ["id": "p2", "name": "Docs", "status": "planned", "team_ids": ["t1"], "created_at": "2025-12-01T00:00:00.000Z"],
            ["id": "p3", "name": "Old", "status": "started", "team_ids": ["t1"], "last_update_at": "2025-12-01T10:00:00.000Z",
             "created_at": "2025-11-01T00:00:00.000Z"],
        ],
        "project_updates": [
            ["id": "up1", "project_id": "p1", "user_id": "u1", "health": "on_track", "body": "Kickoff",
             "created_at": "2026-01-18T10:00:00.000Z"],
        ],
        "initiatives": [["id": "in1", "name": "Native apps", "status": "active", "owner_id": "u2", "created_at": "2025-12-01T00:00:00.000Z"]],
        "initiative_updates": [
            ["id": "iu1", "initiative_id": "in1", "user_id": "u2", "health": "at_risk", "body": "iPhone sync needs **another pass**.",
             "changes": [["field": "status", "from": "planned", "to": "active"], ["field": "owner_id", "from": nil, "to": "u2"]],
             "created_at": "2026-01-19T09:00:00.000Z"],
        ],
        "reactions": [
            ["id": "r1", "initiative_update_id": "iu1", "user_id": "u2", "emoji": "🎉", "created_at": "2026-01-19T10:00:00.000Z"],
            ["id": "r2", "project_update_id": "up1", "user_id": "u2", "emoji": "👍", "created_at": "2026-01-19T10:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

// MARK: PROJ-54: share an update

@MainActor @Test func copyingAnUpdateGoesThroughThePasteboard() throws {
    let ws = try sharingFixture()
    let pb = RecordingPasteboard()

    #expect(ws.copyUpdateLink(.project("up1"), to: pb) == "tangent://project-update/up1")
    #expect(ws.copyUpdateLink(.initiative("iu1"), to: pb) == "tangent://initiative-update/iu1")
    let md = try #require(ws.copyUpdateMarkdown(.project("up1"), to: pb))
    #expect(md == ws.updateMarkdown("up1"))
    let imd = try #require(ws.copyUpdateMarkdown(.initiative("iu1"), to: pb))
    #expect(pb.strings == ["tangent://project-update/up1", "tangent://initiative-update/iu1", md, imd], "each copy lands on the pasteboard once, in order")

    // Nothing is copied for an update that isn't there.
    #expect(ws.copyUpdateLink(.initiative("gone"), to: pb) == nil && ws.copyUpdateMarkdown(.project("gone"), to: pb) == nil)
    #expect(pb.strings.count == 4)
}

@MainActor @Test func anInitiativeUpdateSharesAsMarkdownWithItsChanges() throws {
    let ws = try sharingFixture()
    let md = try #require(ws.shareMarkdown(.initiative("iu1")))
    #expect(md.hasPrefix("## Native apps: At risk\n\n_Jonas Weber, 2026-01-19_\n\niPhone sync needs **another pass**.\n"))
    #expect(md.contains("**Since the last update**\n\n- Status changed from Planned to Active\n- Owner set to Jonas Weber\n"))
    #expect(md.hasSuffix("[Open in Tangent](tangent://initiative-update/iu1)\n"))
}

@MainActor @Test func updateLinksResolveToTheirUpdate() throws {
    let ws = try sharingFixture()
    #expect(ws.updateRef(link: try #require(URL(string: "tangent://project-update/up1"))) == .project("up1"))
    #expect(ws.updateRef(link: try #require(URL(string: "tangent://initiative-update/iu1"))) == .initiative("iu1"))
    #expect(ws.updateRef(link: try #require(URL(string: "tangent://initiative-update/gone"))) == nil, "a deleted or hidden update")
    #expect(ws.updateRef(link: try #require(URL(string: "tangent://project/p1"))) == nil)
    // A page link with the server in front opens the same update.
    #expect(PageLink.appLink(try #require(URL(string: "tangent://tracker.example:7830/initiative-update/iu1")))?.absoluteString == "tangent://initiative-update/iu1")
}

// MARK: PROJ-53: reactions on initiative updates

@MainActor @Test func initiativeUpdatesTakeTheSameReactions() throws {
    let ws = try sharingFixture()
    #expect(ws.reactionGroups(on: .initiativeUpdate("iu1")).map { "\($0.emoji)\($0.count)\($0.mine)" } == ["🎉1false"])
    ws.toggleReaction("🎉", on: .initiativeUpdate("iu1"))
    let add = try #require(ws.store.outbox().last)
    #expect(add.entity == "reactions" && add.kind == "create" && add.data == ["initiative_update_id": "iu1", "emoji": "🎉"])
    let party = try #require(ws.reactionGroups(on: .initiativeUpdate("iu1")).first)
    #expect(party.count == 2 && party.mine)
    ws.toggleReaction("🎉", on: .initiativeUpdate("iu1"))
    #expect(ws.store.outbox().last?.kind == "delete")
    #expect(ws.reactionGroups(on: .initiativeUpdate("iu1")).first?.count == 1)
    #expect(ws.reactionGroups(on: .projectUpdate("up1")).map(\.emoji) == ["👍"], "targets stay apart")
}

// MARK: PROJ-58: latest-update filter, any relative span or calendar day

@MainActor @Test func theLatestUpdateFilterTakesAnySpanOrDay() throws {
    let ws = try sharingFixture()
    let all = ws.sortedProjects
    let now = try #require(Dates.parse("2026-01-20T12:00:00.000Z"))
    let names = { (f: LatestUpdateFilter) in ws.projects(all, latestUpdate: f, now: now).map(\.name).sorted() }

    // Modes and their values.
    #expect(LatestUpdateFilter.within(days: 7).mode == .within && LatestUpdateFilter.within(days: 7).days == 7)
    #expect(LatestUpdateFilter.before("2026-01-01").mode == .before && LatestUpdateFilter.before("2026-01-01").day == "2026-01-01")
    #expect(LatestUpdateFilter.Mode.allCases.count == 5)

    // Switching between relative modes keeps the span; to a day starts that many days back;
    // back to relative turns the day into the span up to now.
    let week = LatestUpdateFilter.within(days: 7)
    #expect(week.with(mode: .notWithin, now: now) == .notWithin(days: 7))
    #expect(week.with(mode: .since, now: now) == .since("2026-01-13"))
    #expect(LatestUpdateFilter.before("2026-01-10").with(mode: .within, now: now) == .within(days: 7), "10 days back, snapped to the span menu")
    #expect(LatestUpdateFilter.since("2026-01-20").with(mode: .notWithin, now: now) == .notWithin(days: 1), "at least a day")
    #expect(week.with(mode: .never, now: now) == .never)
    #expect(LatestUpdateFilter.never.with(mode: .before, now: now) == .before("2026-01-06"), "two weeks back by default")
    #expect(LatestUpdateFilter.never.with(mode: .within, now: now) == .within(days: 14))

    // Any span and any day.
    #expect(week.with(days: 3) == .within(days: 3) && LatestUpdateFilter.notWithin(days: 30).with(days: 60) == .notWithin(days: 60))
    #expect(LatestUpdateFilter.since("2026-01-01").with(day: "2025-11-15") == .since("2025-11-15"))
    #expect(LatestUpdateFilter.within(days: 2).with(day: "2025-11-15") == .within(days: 2), "a day means nothing to a span")
    #expect(names(.within(days: 3)) == ["Sync engine"] && names(.within(days: 1)) == [])
    #expect(names(.notWithin(days: 60)) == ["Docs"], "Old was updated 50 days ago")
    #expect(names(.since("2025-11-15")) == ["Old", "Sync engine"])
    #expect(names(.before("2025-12-02")) == ["Docs", "Old"])
    #expect(LatestUpdateFilter.within(days: 1).title == "Updated in the last day" && LatestUpdateFilter.notWithin(days: 1).title == "No update in a day")
    #expect(LatestUpdateFilter.within(days: 3).title == "Updated in the last 3 days")
    #expect(LatestUpdateFilter.spans.contains(3) && LatestUpdateFilter.spans.contains(90))

    // The picker's calendar day, read and written in UTC so it never shifts a day.
    let picked = try #require(LatestUpdateFilter.date(of: "2025-11-15"))
    #expect(LatestUpdateFilter.day(of: picked) == "2025-11-15")
    #expect(LatestUpdateFilter.day(of: try #require(Dates.parse("2025-11-15T23:30:00.000Z"))) == "2025-11-15")
    #expect(LatestUpdateFilter.before("2025-12-02").valueTitle == "Dec 2, 2025" && LatestUpdateFilter.within(days: 1).valueTitle == "1 day")
}

// MARK: Wave 29 fixes to the latest-update filter

/// A day the filter can't read matches nothing, whether or not the project has an update.
@Test func anUnreadableDayInTheLatestUpdateFilterMatchesNothing() throws {
    let now = try #require(Dates.parse("2026-01-20T12:00:00.000Z"))
    let last = try #require(Dates.parse("2025-12-01T10:00:00.000Z"))
    for f in [LatestUpdateFilter.before("not-a-day"), .before(""), .since("not-a-day"), .since("")] {
        #expect(!f.matches(last, now: now), "\(f) with an update")
        #expect(!f.matches(nil, now: now), "\(f) without one")
    }
    #expect(LatestUpdateFilter.before("2025-12-02").matches(nil, now: now), "a readable day still counts never-updated projects")
}

/// Switching from a day to a span picks the nearest span the menu offers, so a menu item is
/// checked. A span already chosen is kept as it is.
@Test func aSpanFromADaySnapsToTheSpanMenu() throws {
    let now = try #require(Dates.parse("2026-01-20T12:00:00.000Z"))
    #expect(LatestUpdateFilter.before("2026-01-10").with(mode: .within, now: now) == .within(days: 7), "10 days: 7 is nearer than 14")
    #expect(LatestUpdateFilter.since("2026-01-08").with(mode: .within, now: now) == .within(days: 14), "12 days")
    #expect(LatestUpdateFilter.before("2025-10-20").with(mode: .notWithin, now: now) == .notWithin(days: 90), "92 days")
    #expect(LatestUpdateFilter.since("2026-01-20").with(mode: .notWithin, now: now) == .notWithin(days: 1))
    #expect(LatestUpdateFilter.since("2020-01-01").with(mode: .within, now: now) == .within(days: 365))
    for d in [3, 10, 45] {
        #expect(LatestUpdateFilter.within(days: d).with(mode: .notWithin, now: now) == .notWithin(days: d), "a chosen span stays")
    }
    for mode in [LatestUpdateFilter.Mode.within, .notWithin] {
        for day in ["2026-01-10", "2025-12-31", "2025-06-01", "2026-01-19"] {
            let span = try #require(LatestUpdateFilter.since(day).with(mode: mode, now: now).days)
            #expect(LatestUpdateFilter.spans.contains(span), "\(day) → \(span)")
        }
    }
}

/// A saved project view keeps its latest-update filter: it travels in the view's display JSON as
/// a short token and comes back as the same filter. Anything else reads as no filter.
@Test func savedProjectViewsKeepTheLatestUpdateFilter() throws {
    for f in [LatestUpdateFilter.within(days: 7), .notWithin(days: 45), .since("2025-11-15"), .before("2026-01-01"), .never] {
        #expect(LatestUpdateFilter(token: f.token) == f, "\(f.token)")
        var d = ProjectViewDisplay(grouping: "none")
        d.latestUpdate = f.token
        let json = try JSONEncoder().encode(d)
        #expect(String(decoding: json, as: UTF8.self).contains("\"latestUpdate\""))
        let back = try JSONDecoder().decode(ProjectViewDisplay.self, from: json)
        #expect(back.latestUpdate.flatMap(LatestUpdateFilter.init(token:)) == f)
    }
    for bad in ["", "within", "within:0", "within:x", "since:someday", "before:", "sometime", "never:1"] {
        #expect(LatestUpdateFilter(token: bad) == nil, "\(bad)")
    }
    let old = try JSONDecoder().decode(ProjectViewDisplay.self, from: Data(#"{"grouping":"none"}"#.utf8))
    #expect(old.latestUpdate == nil, "views saved before keep no filter")
}
