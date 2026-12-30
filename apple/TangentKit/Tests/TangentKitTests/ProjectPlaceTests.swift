import Foundation
import Testing
@testable import TangentKit

// The parts a project's and an initiative's page share (`ProjectPlace.swift`), and the graph with
// little data (`ProjectGraph.series`).

private let utc: Calendar = {
    var c = Calendar(identifier: .iso8601)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()
private let monday = Dates.parse("2026-12-28T00:00:00.000Z")!
private func iso(_ d: Date) -> String { Dates.fractional.string(from: d) }
private func hour(_ n: Double) -> Date { monday.addingTimeInterval(n * 3_600) }

/// The project from the crash recording: 34 issues, 22 done, no lead, members, dates or
/// milestones, everything written by agents within two days.
@MainActor
private func fleet() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let issues: [Row] = (0..<34).map { n in
        var r: Row = ["id": .string("i\(n)"), "team_id": "t1", "number": .number(Double(n + 1)), "title": .string("Issue \(n)"), "state_id": n < 22 ? "done" : "todo",
                      "project_id": "p1", "sort_order": .number(Double(n)), "agent_id": .string("a\(n % 3)"), "creator_id": "u1",
                      "created_at": .string(iso(hour(10 + Double(n) * 0.5)))]
        if n < 22 { r["completed_at"] = .string(iso(hour(12 + Double(n)))) }
        return r
    }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Robin Day"], ["id": "u2", "name": "Ola Berg"], ["id": "bot", "name": "Checker", "agent": ["owner_id": "u2"]]],
        "teams": [["id": "t1", "key": "FLEET", "name": "Fleet", "cycles_off": false], ["id": "t2", "key": "OFF", "name": "Off", "cycles_off": true], ["id": "t3", "key": "OLD", "name": "Old"]],
        "workflow_states": [["id": "todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1], ["id": "done", "team_id": "t1", "name": "Done", "type": "completed", "position": 2]],
        "agent_identities": (0..<3).map { ["id": .string("a\($0)"), "owner_id": "u1", "name": .string("Agent \($0)"), "color": "#123456", "created_at": .string(iso(hour(Double($0))))] }
            + [["id": "ghost", "owner_id": "u1", "name": "Unnamed agent", "color": "#6B6F76", "introduced": false]],
        "projects": [["id": "p1", "name": "Fleet", "status": "backlog", "team_ids": ["t1"], "agent_ids": ["bot", "a0", "gone"], "member_ids": ["u2"], "agent_instructions": "Be kind.", "summary": ""],
                     ["id": "p-old", "name": "From an old server", "status": "backlog", "team_ids": ["t1"]]],
        "initiatives": [["id": "top", "name": "Year", "agent_ids": [], "agent_instructions": "One."], ["id": "sub", "name": "Quarter", "agent_instructions": "Two.", "agent_ids": []],
                        ["id": "quiet", "name": "Quiet", "agent_instructions": "", "agent_ids": []]],
        "initiative_parents": [["id": "e1", "initiative_id": "sub", "parent_id": "top"]],
        "initiative_projects": [["id": "l1", "initiative_id": "sub", "project_id": "p1"], ["id": "l2", "initiative_id": "quiet", "project_id": "p1"]],
        "issues": issues,
    ], seq: 1)
    return ws
}

@MainActor
@Test func aProjectWithTwoDaysOfDataHasALineToDraw() throws {
    let ws = try fleet()
    let events = ProjectGraph.events(fromIssues: ws.issues(inProject: "p1"))
    let now = hour(40)
    let points = ProjectGraph.series(events, now: now, calendar: utc)
    #expect(points.map(\.scope) == [0, 28, 34])
    #expect(points.map(\.completed) == [0, 12, 22])
    #expect(points.last?.at == now)
    #expect(zip(points, points.dropFirst()).allSatisfy { $0.at < $1.at })
    #expect(ProjectGraph.predict(ProjectGraph.weekly(events, now: now, calendar: utc), now: now) == nil)
    let axis = ProjectGraphAxis(start: points[0].start, now: now, target: nil, prediction: nil)
    #expect(axis.start < axis.end && axis.historyShare(now: now) > 0.9)
    let share = try #require(ws.progressBreakdown(project: "p1", by: .assignees).first)
    #expect((share.key, share.done, share.total) == (nil, 22, 34))
    #expect(ws.progressBreakdown(project: "p1", by: .cycles).map(\.key) == [nil])
}

@Test func seriesSurvivesOddDates() {
    let e = { (at: Date) in ProgressEvent(issueId: "x", at: at, inScope: true) }
    #expect(ProjectGraph.series([], now: monday, calendar: utc).isEmpty)
    // A project that starts later, and an issue from the future.
    #expect(ProjectGraph.series([e(hour(5))], start: hour(500), now: hour(6), calendar: utc).count == 2)
    #expect(ProjectGraph.series([e(hour(50))], start: hour(1), now: hour(6), calendar: utc).isEmpty)
    // An unreadable time doesn't stretch the graph over centuries, nor does a start years ago.
    #expect(ProjectGraph.series([e(.distantPast), e(hour(5))], now: hour(6), calendar: utc).count == 2)
    #expect(ProjectGraph.weekly([e(.distantPast), e(hour(5))], now: hour(6), calendar: utc).count == 1)
    #expect(ProjectGraph.series([e(hour(5))], start: Date(timeIntervalSince1970: 0), now: hour(6), calendar: utc).count < 40)
    // Created this very second, at midnight.
    let first = ProjectGraph.series([e(monday)], now: monday, calendar: utc)
    #expect(first.count == 1)
    // A long project gets a point per week.
    #expect(ProjectGraph.series([e(monday.addingTimeInterval(-300 * 86_400))], now: monday, calendar: utc).count < 50)
}

@MainActor
@Test func peopleAndAgentsStayApart() throws {
    let ws = try fleet()
    let place = ProjectPlace.project("p1")
    let m = ws.members(of: place)
    #expect(m.people.map(\.name) == ["Ola Berg"])
    #expect(m.agents.map(\.name) == ["Agent 0", "Checker"], "one whose profile is gone is left out")
    #expect(m.agents.allSatisfy(\.isAgent) && m.summary == "1 person, 2 agents")
    // Members first, then the ones that came last; never the unnamed stand-in.
    #expect(ws.agentCandidates(for: place).map(\.name) == ["Checker", "Agent 0", "Agent 2", "Agent 1"])
    ws.toggleMember(place, agent: "a1")
    ws.toggleMember(place, agent: "bot")
    ws.toggleMember(place, person: "u1")
    #expect(ws.projects["p1"]?.agentIds == ["a0", "gone", "a1"])
    #expect(ws.projects["p1"]?.memberIds == ["u2", "u1"])
    // A server from before agent members: nothing to write to.
    #expect(!ws.hasAgentMembers(.project("p-old")))
    ws.toggleMember(.project("p-old"), agent: "a1")
    #expect(ws.projects["p-old"]?.agentIds == nil)
}

@MainActor
@Test func instructionsInheritAndHaveALimit() throws {
    let ws = try fleet()
    #expect(ws.inheritedInstructions(.project("p1")).map(\.name) == ["Year", "Quarter"], "outermost first, empty ones left out")
    #expect(ws.inheritedInstructions(.initiative("sub")).map(\.name) == ["Year"])
    #expect(ws.agentInstructions(.project("p-old")) == nil)
    ws.setAgentInstructions(.project("p1"), "Be brief.")
    #expect(ws.agentInstructions(.project("p1")) == "Be brief.")
    ws.setAgentInstructions(.project("p1"), String(repeating: "x", count: AgentInstructions.maxCharacters + 1))
    #expect(ws.agentInstructions(.project("p1")) == "Be brief.", "too long: kept out of the queue")
    #expect(AgentInstructions.limitNote("short") == nil)
    #expect(AgentInstructions.limitNote(String(repeating: "x", count: 15_000))?.contains("of") == true)
    #expect(AgentInstructions.limitNote(String(repeating: "x", count: 16_002))?.hasPrefix("2 characters") == true)
    ws.setSummary(.project("p1"), " One\nline ")
    #expect(ws.projects["p1"]?.summary == "One line")
}

@MainActor
@Test func teamsShowCyclesUnlessSomeoneSwitchedThemOff() throws {
    let ws = try fleet()
    #expect(ws.teams["t1"]?.showsCycles == true)
    #expect(ws.teams["t2"]?.showsCycles == false)
    #expect(ws.teams["t3"]?.showsCycles == false, "an older server doesn't tell")
}

@Test func longListsFoldAndPickersSearch() {
    #expect(ShortList.shown(77, limit: 5, all: false) == 5)
    #expect(ShortList.shown(77, limit: 5, all: true) == 77)
    #expect(ShortList.shown(6, limit: 5, all: false) == 6)
    let rows: [(title: String, detail: String?)] = [("Ola Berg", "ola@example.com"), ("Zoë Olsen", nil), ("Harbor", "Robin's agent")]
    #expect(PickerSearch.matches("", rows) == [0, 1, 2])
    #expect(PickerSearch.matches("ol", rows) == [0, 1])
    #expect(PickerSearch.matches("zoe", rows) == [1])
    #expect(PickerSearch.matches("robin har", rows) == [2])
    #expect(PickerSearch.matches("nobody", rows).isEmpty)
}

@Test func theFanOpensBetweenTheFastAndTheSlowPace() {
    let week: TimeInterval = 7 * 86_400
    let p = ProjectPrediction(velocity: 5, remaining: 10, weeks: 2, likely: monday.addingTimeInterval(2 * week), optimistic: monday.addingTimeInterval(week), pessimistic: monday.addingTimeInterval(4 * week))
    let wide = ProjectGraphAxis(start: monday.addingTimeInterval(-8 * week), now: monday, target: nil, prediction: p)
    let fan = ProjectFan(p, axis: wide, now: monday, completed: 10, scope: 20).edges
    #expect(fan.map(\.high) == [10, 20, 20])
    #expect(fan.map(\.low) == [10, 12.5, 20])
    // Cut off by a short axis: neither edge reaches the scope yet, and the slow one stays below.
    let short = ProjectGraphAxis(start: monday.addingTimeInterval(-86_400), now: monday, target: nil, prediction: p)
    let cut = ProjectFan(p, axis: short, now: monday, completed: 10, scope: 20).edges
    #expect(cut.count == 2 && cut[1].low < cut[1].high && cut[1].high < 20)
}

@MainActor
@Test func activityNamesWhoJoined() throws {
    let ws = try fleet()
    let entry = { (field: String, from: JSON, to: JSON, agent: String?) throws -> ProjectActivity in
        let o: JSON = .object(["kind": "changed", "at": "2026-12-29T10:00:00.000Z", "actor_id": "u1", "agent_id": agent.map(JSON.string) ?? .null, "field": .string(field), "from": from, "to": to])
        return try JSONDecoder().decode(ProjectActivity.self, from: JSONEncoder().encode(o))
    }
    #expect(ws.describe(try entry("agent_ids", ["a0"], ["a0", "a1"], "a1")) == "joined")
    #expect(ws.describe(try entry("agent_ids", ["a0", "a1"], ["a1"], "a0")) == "left")
    #expect(ws.describe(try entry("agent_ids", [], ["a0", "bot"], nil)) == "added agents Agent 0, Checker")
    #expect(ws.describe(try entry("member_ids", ["u2"], [], nil)) == "removed member Ola Berg")
    // The first change after an upgrade: a field appears, nobody moved.
    #expect(ws.describe(try entry("agent_ids", .null, [], nil)) == nil)
    let twice = try entry("member_ids", [], ["u2"], nil)
    #expect(ws.recent([twice, twice]).count == 1)
}
