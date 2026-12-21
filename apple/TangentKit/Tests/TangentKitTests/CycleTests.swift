import Foundation
import Testing
@testable import TangentKit

// Cycle analytics: scope by points or issues, the success score, capacity, the graph series,
// gaps between cycles, "added after start", and the writes behind the cycle actions.

private func date(_ s: String) -> Date { Dates.parse(s)! }

@MainActor
private func cycleFixture(estimates: Bool = true, blankAsOne: Bool = true, cooldown: Int = 0) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya"], ["id": "u2", "name": "Jonas"], ["id": "u3", "name": "Ola"]],
        "teams": [[
            "id": "t1", "key": "TNG", "name": "Core", "issue_seq": 9, "timezone": "Europe/Zurich",
            "cycles_enabled": true, "cycle_duration_weeks": 1, "cycle_start_day": 1, "cycle_cooldown_weeks": .from(cooldown),
            "upcoming_cycle_count": 2, "estimates_enabled": .bool(estimates), "estimate_blank_as_one": .bool(blankAsOne),
            "cycle_auto_add_started": true, "cycle_late_credit": true, "cycle_first_start": "2026-11-02",
        ]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"], ["id": "m2", "team_id": "t1", "user_id": "u2"], ["id": "m3", "team_id": "t1", "user_id": "u3"]],
        "workflow_states": [
            ["id": "todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "doing", "team_id": "t1", "name": "In Progress", "type": "started", "position": 2],
            ["id": "done", "team_id": "t1", "name": "Done", "type": "completed", "position": 3],
            ["id": "dropped", "team_id": "t1", "name": "Canceled", "type": "canceled", "position": 4],
        ],
        // Two finished weeks, the running one (Dec 7, Zurich midnight), and the next.
        "cycles": [
            ["id": "c1", "team_id": "t1", "number": 1, "starts_at": "2026-11-22T23:00:00.000Z", "ends_at": "2026-11-29T23:00:00.000Z", "completed_at": "2026-11-29T23:01:00.000Z"],
            ["id": "c2", "team_id": "t1", "number": 2, "starts_at": "2026-11-29T23:00:00.000Z", "ends_at": "2026-12-06T23:00:00.000Z", "completed_at": "2026-12-06T23:01:00.000Z"],
            ["id": "c3", "team_id": "t1", "number": 3, "starts_at": "2026-12-06T23:00:00.000Z", "ends_at": "2026-12-13T23:00:00.000Z", "description": "Ship sync"],
            ["id": "c4", "team_id": "t1", "number": 4, "starts_at": "2026-12-13T23:00:00.000Z", "ends_at": "2026-12-20T23:00:00.000Z"],
            ["id": "c5", "team_id": "t1", "number": 5, "starts_at": "2026-12-27T23:00:00.000Z", "ends_at": "2027-01-03T23:00:00.000Z"],
        ],
        "cycle_snapshots": [
            ["id": "c1:2026-11-29", "cycle_id": "c1", "team_id": "t1", "day": "2026-11-29", "scope": 10, "started": 2, "completed": 6, "unit": "points"],
            ["id": "c2:2026-12-06", "cycle_id": "c2", "team_id": "t1", "day": "2026-12-06", "scope": 12, "started": 0, "completed": 10, "unit": "points"],
            ["id": "c3:2026-12-07", "cycle_id": "c3", "team_id": "t1", "day": "2026-12-07", "scope": 8, "started": 0, "completed": 0, "unit": "points"],
            ["id": "c3:2026-12-08", "cycle_id": "c3", "team_id": "t1", "day": "2026-12-08", "scope": 9, "started": 3, "completed": 1, "unit": "points"],
        ],
        "issues": [
            ["id": "a", "team_id": "t1", "number": 1, "title": "A", "state_id": "done", "estimate": 3, "cycle_id": "c3", "cycle_added_at": "2026-12-01T09:00:00.000Z", "label_ids": []],
            ["id": "b", "team_id": "t1", "number": 2, "title": "B", "state_id": "doing", "estimate": 5, "cycle_id": "c3", "cycle_added_at": "2026-12-08T09:00:00.000Z", "label_ids": []],
            ["id": "c", "team_id": "t1", "number": 3, "title": "C", "state_id": "todo", "cycle_id": "c3", "label_ids": []],
            ["id": "d", "team_id": "t1", "number": 4, "title": "D", "state_id": "dropped", "estimate": 8, "cycle_id": "c3", "label_ids": []],
            ["id": "n1", "team_id": "t1", "number": 5, "title": "Next 1", "state_id": "todo", "estimate": 8, "cycle_id": "c4", "label_ids": []],
            ["id": "n2", "team_id": "t1", "number": 6, "title": "Next 2", "state_id": "todo", "estimate": 5, "cycle_id": "c4", "label_ids": []],
            ["id": "loose", "team_id": "t1", "number": 7, "title": "Loose", "state_id": "doing", "label_ids": []],
        ],
    ], seq: 10)
    return ws
}

@MainActor
@Test func cycleFieldsDecode() throws {
    let ws = try cycleFixture()
    let t = try #require(ws.teams["t1"])
    #expect(t.cycleAutoAddStarted && !t.cycleAutoAddCompleted && t.cycleLateCredit && t.cycleFirstStart == "2026-11-02")
    #expect(ws.cycles["c3"]?.description == "Ship sync")
    #expect(ws.cycleSnapshots.count == 4)
    #expect(ws.issues["b"]?.cycleAddedAt == date("2026-12-08T09:00:00.000Z"))
}

@MainActor
@Test func scopeCountsPointsWithTheTeamDefaultOrIssues() throws {
    // 3 done + 5 started + 1 for the unestimated issue; the canceled 8 is out.
    let ws = try cycleFixture()
    #expect(ws.cycleProgress("c3") == CycleProgress(scope: 9, started: 5, completed: 3, unit: .points))
    let noDefault = try cycleFixture(blankAsOne: false)
    #expect(noDefault.cycleProgress("c3")?.scope == 8, "blank estimates count as nothing without the team default")
    let counted = try cycleFixture(estimates: false)
    #expect(counted.cycleProgress("c3") == CycleProgress(scope: 3, started: 1, completed: 1, unit: .issues), "no estimates: issues")
    #expect(CycleProgress.amount(1, .issues) == "1 issue" && CycleProgress.amount(9, .points) == "9 points")
}

@MainActor
@Test func successScoreCountsStartedWorkAsAQuarter() throws {
    let ws = try cycleFixture()
    // Live: (3 + 0.25 × 5) / 9.
    #expect(abs((ws.cycleScore("c3") ?? 0) - 4.25 / 9) < 1e-9)
    // Completed cycles use their frozen final day: (6 + 0.5) / 10 and 10 / 12.
    #expect(abs((ws.cycleScore("c1") ?? 0) - 0.65) < 1e-9)
    #expect(abs((ws.cycleScore("c2") ?? 0) - 10.0 / 12) < 1e-9)
    #expect(CycleProgress(scope: 0, started: 0, completed: 0, unit: .issues).score == nil, "an empty cycle has no score")
    #expect(CycleProgress(scope: 4, started: 4, completed: 4, unit: .issues).score == 1, "capped at 100%")
}

@MainActor
@Test func capacityComesFromRecentVelocityOrTeamSize() throws {
    let ws = try cycleFixture()
    let now = date("2026-12-08T12:00:00.000Z")
    // Velocity: (6 + 10) / 2 points per 7-day cycle; next cycle plans 13.
    let cap = try #require(ws.cycleCapacity("c4", now: now))
    #expect(cap.basis == .velocity(cycles: 2) && cap.capacity == 8 && cap.planned == 13 && !cap.fits)
    #expect(abs(cap.load - 13.0 / 8) < 1e-9)
    #expect(ws.cycleCapacity("c3", now: now) == nil, "the dial is for cycles that have not started")

    // No history: three members, one unit each per week.
    let fresh = Workspace(store: try LocalStore.inMemory())
    fresh.replaceAll(entities: [
        "teams": [["id": "t1", "key": "NEW", "name": "New", "issue_seq": 0, "cycles_enabled": true]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"], ["id": "m2", "team_id": "t1", "user_id": "u2"], ["id": "m3", "team_id": "t1", "user_id": "u3"]],
        "users": [["id": "u1", "name": "A"], ["id": "u2", "name": "B"], ["id": "u3", "name": "C"]],
        "workflow_states": [["id": "todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "cycles": [["id": "x", "team_id": "t1", "number": 1, "starts_at": "2026-12-14T00:00:00.000Z", "ends_at": "2026-12-28T00:00:00.000Z"]],
        "issues": [["id": "i", "team_id": "t1", "number": 1, "title": "I", "state_id": "todo", "cycle_id": "x", "label_ids": []]],
    ], seq: 1)
    let guess = try #require(fresh.cycleCapacity("x", now: now))
    #expect(guess.basis == .teamSize(members: 3) && guess.capacity == 6 && guess.planned == 1 && guess.fits)
}

/// A cycle closed after a few hours (start next now, end today) is too short to measure: it
/// must not count as a full day of velocity and swing the estimate. Velocity is the work
/// finished over the days the cycles actually ran.
@MainActor
@Test func capacityIgnoresCyclesClosedWithinADay() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    let now = date("2026-12-08T12:00:00.000Z")
    ws.replaceAll(entities: [
        "teams": [["id": "t1", "key": "NEW", "name": "New", "issue_seq": 0, "cycles_enabled": true, "estimates_enabled": true]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"], ["id": "m2", "team_id": "t1", "user_id": "u2"], ["id": "m3", "team_id": "t1", "user_id": "u3"]],
        "users": [["id": "u1", "name": "A"], ["id": "u2", "name": "B"], ["id": "u3", "name": "C"]],
        "workflow_states": [["id": "todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "cycles": [
            // A full week with 7 points done, then one closed three hours in with nothing done.
            ["id": "w", "team_id": "t1", "number": 1, "starts_at": "2026-11-30T00:00:00.000Z", "ends_at": "2026-12-07T00:00:00.000Z", "completed_at": "2026-12-07T00:00:00.000Z"],
            ["id": "h", "team_id": "t1", "number": 2, "starts_at": "2026-12-07T00:00:00.000Z", "ends_at": "2026-12-07T03:00:00.000Z", "completed_at": "2026-12-07T03:00:00.000Z"],
            ["id": "next", "team_id": "t1", "number": 3, "starts_at": "2026-12-14T00:00:00.000Z", "ends_at": "2026-12-21T00:00:00.000Z"],
            // Rescheduled to three days.
            ["id": "short", "team_id": "t1", "number": 4, "starts_at": "2026-12-21T00:00:00.000Z", "ends_at": "2026-12-24T00:00:00.000Z"],
        ],
        "cycle_snapshots": [
            ["id": "w:2026-12-06", "cycle_id": "w", "team_id": "t1", "day": "2026-12-06", "scope": 9, "started": 0, "completed": 7, "unit": "points"],
            ["id": "h:2026-12-07", "cycle_id": "h", "team_id": "t1", "day": "2026-12-07", "scope": 4, "started": 0, "completed": 0, "unit": "points"],
        ],
        "issues": [["id": "i", "team_id": "t1", "number": 1, "title": "I", "state_id": "todo", "estimate": 5, "cycle_id": "next", "label_ids": []]],
    ], seq: 1)
    let cap = try #require(ws.cycleCapacity("next", now: now))
    #expect(cap.basis == .velocity(cycles: 1), "the three-hour cycle is not measured")
    #expect(cap.capacity == 7, "one point a day over the week that ran, not half that")
    let short = try #require(ws.cycleCapacity("short", now: now))
    #expect(short.capacity == 3, "a three-day cycle gets three days of velocity")

    // With only cycles closed within a day, the team-size guess applies, and a three-day cycle
    // still gets a share of it (3 members × 3/7 week ≈ 1), not nothing.
    ws.apply(ops: [Op(seq: 2, entity: "cycles", id: "w", kind: "delete", data: nil)])
    let guess = try #require(ws.cycleCapacity("short", now: now))
    #expect(guess.basis == .teamSize(members: 3) && guess.capacity == 1)
}

@MainActor
@Test func graphUsesRecordedDaysAndALiveToday() throws {
    let ws = try cycleFixture()
    let now = date("2026-12-09T10:00:00.000Z")
    let g = try #require(ws.cycleGraph("c3", now: now))
    #expect(!g.frozen && g.unit == .points)
    #expect(g.points.count == 3, "Dec 7, Dec 8, and today from the issues")
    #expect(g.points.map(\.completed) == [0, 1, 3])
    #expect(g.points.last?.scope == 9)
    var cal = Calendar(identifier: .gregorian); cal.timeZone = TimeZone(identifier: "Europe/Zurich")!
    #expect(g.points.first?.date == cal.date(from: DateComponents(year: 2026, month: 12, day: 7)), "days are the team's local days")
    #expect(g.ideal(at: g.start) == 0 && g.ideal(at: g.end) == 9)
    #expect(abs(g.ideal(at: g.start.addingTimeInterval(3.5 * 86_400)) - 4.5) < 1e-9)

    let past = try #require(ws.cycleGraph("c2", now: now))
    #expect(past.frozen && past.points.count == 1 && past.points[0].completed == 10, "a completed cycle shows its frozen days only")
}

@MainActor
@Test func gapsBetweenCyclesShowAsCooldownAdjustedOrPaused() throws {
    let ws = try cycleFixture()
    #expect(ws.cycleGaps(team: "t1") == ["c4": .paused(days: 7)], "no cooldown configured: the week before cycle 5 is a pause")
    let withCooldown = try cycleFixture(cooldown: 1)
    #expect(withCooldown.cycleGaps(team: "t1")["c4"] == .cooldown(days: 7))
    let longer = try cycleFixture(cooldown: 2)
    #expect(longer.cycleGaps(team: "t1")["c4"] == .adjusted(days: 7))
    #expect(CycleGap.paused(days: 7).title == "Paused · 7 days")
}

@MainActor
@Test func addedAfterStartFilter() throws {
    let ws = try cycleFixture()
    #expect(ws.cycleAddition(ws.issues["a"]!) == .planned)
    #expect(ws.cycleAddition(ws.issues["b"]!) == .added)
    #expect(ws.cycleAddition(ws.issues["c"]!) == .planned, "unknown join time counts as planned")
    #expect(ws.cycleAddition(ws.issues["loose"]!) == nil)
    let now = date("2026-12-09T10:00:00.000Z")
    let added = ViewFilter(conditions: [FilterCondition(.cycleAdded, .in, ["added"])])
    #expect(ws.issues.values.filter { added.matches($0, in: ws, now: now, timeZone: .gmt) }.map(\.id) == ["b"])
    let planned = ViewFilter(conditions: [FilterCondition(.cycleAdded, .in, ["planned"])])
    #expect(Set(ws.issues.values.filter { planned.matches($0, in: ws, now: now, timeZone: .gmt) }.map(\.id)) == ["a", "c", "d", "n1", "n2"])
}

@MainActor
@Test func cycleActionsSendTheServerWrites() throws {
    let ws = try cycleFixture()
    ws.renameCycle("c4", "Polish")
    #expect(ws.store.outbox().last?.data["name"] == .string("Polish"))
    ws.setCycleDescription("c4", "")
    #expect(ws.store.outbox().last?.data["description"] == .null)
    // Dates go as midnight of the team's local day.
    ws.rescheduleCycle("c5", start: date("2026-12-28T22:30:00.000Z"))
    #expect(ws.store.outbox().last?.data["starts_at"] == .string("2026-12-27T23:00:00.000Z"))
    #expect(ws.cycles["c5"]?.startsAt == date("2026-12-27T23:00:00.000Z"), "applied locally right away")
    ws.rescheduleCycle("c5", end: date("2027-01-04T23:30:00.000Z"))
    #expect(ws.store.outbox().last?.data["ends_at"] == .string("2027-01-04T23:00:00.000Z"), "23:30 UTC is already the 5th in Zurich")
    let now = date("2026-12-09T10:00:00.000Z")
    ws.startCycleNow("c4", now: now)
    #expect(ws.store.outbox().last?.data["starts_at"] == .string("2026-12-09T10:00:00.000Z"))
    ws.endCycleToday("c3", now: now)
    #expect(ws.store.outbox().last?.data["ends_at"] == .string("2026-12-09T10:00:00.000Z"))
    #expect(ws.looseStartedIssues(team: "t1").map(\.id) == ["loose"])
    ws.setCycleAutoAddStarted(team: "t1", true, existing: "backlog")
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "teams" && m.data["cycle_auto_add_existing"] == .string("backlog"))
}

/// Renaming a cycle to a number: the server renumbers it and clears the name. Its ops can come
/// down the stream while the rename is still pending; once acknowledged, the server's row shows.
@Test @MainActor func renumberingShowsTheServerRowAfterTheStreamWins() throws {
    let ws = try cycleFixture()
    ws.renameCycle("c5", "10")
    #expect(ws.cycles["c5"]?.displayName == "10", "optimistic")
    let server = Op(seq: 900, entity: "cycles", id: "c5", kind: "upsert", data: [
        "id": "c5", "team_id": "t1", "number": 10, "name": .null,
        "starts_at": "2026-12-27T23:00:00.000Z", "ends_at": "2027-01-03T23:00:00.000Z",
    ])
    ws.apply(ops: [server])                      // the stream, before the ack
    #expect(ws.cycles["c5"]?.displayName == "10", "still pending: the edit stays on top")
    ws.store.removeFromOutbox(Set(ws.store.outbox().map(\.mutation_id)))
    ws.apply(ops: [server], advance: false, acknowledged: ["cycles/c5"])      // the mutate response
    #expect(ws.cycles["c5"]?.displayName == "Cycle 10")
    #expect(ws.cycles["c5"]?.number == 10)
}

/// The mutate response re-reads the stored row only for the edits it acknowledges: other rows
/// in the response that the stream already delivered are left as they are in memory (no extra
/// store reads or re-decoding for every op of every entity).
@Test @MainActor func acknowledgingAnEditReloadsOnlyThatRow() throws {
    let ws = try cycleFixture()
    ws.renameCycle("c4", "Polish")
    // The store diverges from memory for c5 (as it would mid-write); c5 is neither pending nor acknowledged.
    var stored = try #require(ws.store.row(entity: "cycles", id: "c5"))
    stored["name"] = "From the store"
    ws.store.put(entity: "cycles", id: "c5", row: stored)
    let c4 = Op(seq: 1, entity: "cycles", id: "c4", kind: "upsert", data: ["id": "c4", "team_id": "t1", "number": 4, "name": "Polish",
        "starts_at": "2026-12-13T23:00:00.000Z", "ends_at": "2026-12-20T23:00:00.000Z"])
    let c5 = Op(seq: 1, entity: "cycles", id: "c5", kind: "upsert", data: stored)
    ws.store.removeFromOutbox(Set(ws.store.outbox().map(\.mutation_id)))
    ws.apply(ops: [c4, c5], advance: false, acknowledged: ["cycles/c4"])
    #expect(ws.cycles["c5"]?.name == nil, "not acknowledged: memory is left alone")
    #expect(ws.cycles["c4"]?.name == nil, "acknowledged: the stored server row shows again (the stream never delivered the rename)")
}

/// The calendar address response: the download link when the server sends it, else the feed
/// with `?download=1` (servers from before per-person addresses).
@Test func calendarFeedOffersADownload() throws {
    let new = try JSONDecoder().decode(CycleCalendarFeed.self, from: Data("""
    {"url":"https://t.example/api/calendar/cal_a.ics","webcal":"webcal://t.example/api/calendar/cal_a.ics","google":"g","name":"Core cycles","download":"https://t.example/api/calendar/cal_a.ics?download=1"}
    """.utf8))
    #expect(new.downloadURL == "https://t.example/api/calendar/cal_a.ics?download=1")
    let old = try JSONDecoder().decode(CycleCalendarFeed.self, from: Data("""
    {"url":"https://t.example/api/calendar/cal_b.ics","webcal":"w","google":"g","name":"Core cycles"}
    """.utf8))
    #expect(old.download == nil && old.downloadURL == "https://t.example/api/calendar/cal_b.ics?download=1")
}

/// A team that switches estimates off mid-cycle: days recorded in points are not drawn on the
/// same line as today's issue count (the scope line would seem to drop).
@MainActor
@Test func graphKeepsOneUnitWhenEstimatesChange() throws {
    let ws = try cycleFixture(estimates: false)
    let g = try #require(ws.cycleGraph("c3", now: date("2026-12-09T10:00:00.000Z")))
    #expect(g.unit == .issues)
    #expect(g.points.count == 1, "the recorded point days are left out; today counts issues")
    #expect(g.points.last?.scope == 3, "a, b, c (d is canceled)")
}
