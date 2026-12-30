import Foundation
import Testing
@testable import TangentKit

@MainActor
private func fixture(role: String = "admin") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": .string(role), "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"], ["id": "t2", "key": "SEC", "name": "Secret", "private": true]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1", "role": "owner", "created_at": "2026-01-01T00:00:00.000Z"]],
        "workflow_states": [
            ["id": "todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1], ["id": "doing", "team_id": "t1", "name": "Doing", "type": "started", "position": 2],
            ["id": "done", "team_id": "t1", "name": "Done", "type": "completed", "position": 3], ["id": "s-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 1],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Sync drops edits", "state_id": "doing", "due_date": "2026-12-28", "created_at": "2026-12-20T00:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Faster boards", "state_id": "todo", "due_date": "2027-01-04", "created_at": "2026-12-29T00:00:00.000Z"],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Dark icons", "state_id": "done", "created_at": "2026-12-01T00:00:00.000Z", "completed_at": "2026-12-29T09:00:00.000Z"],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Old one", "state_id": "todo", "created_at": "2026-12-01T00:00:00.000Z", "archived_at": "2026-12-10T00:00:00.000Z"],
            ["id": "i5", "team_id": "t2", "number": 1, "title": "Hush", "state_id": "s-todo", "created_at": "2026-12-29T00:00:00.000Z"],
        ],
        "projects": [["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "created_at": "2025-12-01T00:00:00.000Z"]],
        "views": [["id": "v1", "name": "Sync bugs", "shared": true, "filters": [:], "display": [:]], ["id": "v2", "name": "Sync, mine", "shared": false, "filters": [:], "display": [:]]],
        "documents": [
            ["id": "d1", "title": "Sync spec", "body": "", "team_id": "t1", "location": "team", "sort_order": 1, "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-01T00:00:00.000Z"],
            ["id": "d2", "title": "Sync diary", "body": "", "creator_id": "u1", "location": "personal", "sort_order": 2, "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-02-01T00:00:00.000Z"],
        ],
    ], seq: 1)
    return ws
}

struct HomeLayoutTests {
    @Test func halvesStandSideBySideAndLeaveNoHole() {
        #expect(HomeLayout.standard.rows() == [[.glance], [.activity, .contributions], [.agents, .projects], [.topics, .pinned], [.documents, .updates]])
        #expect(HomeLayout.standard.rows(narrow: true).allSatisfy { $0.count == 1 })
        var l = HomeLayout([HomeWidget(.agents, .half), HomeWidget(.glance, .full), HomeWidget(.topics, .half), HomeWidget(.pinned, .half), HomeWidget(.updates, .half)])
        #expect(l.rows() == [[.agents], [.glance], [.topics, .pinned], [.updates]])
        l.setWidth(.pinned, .full)
        #expect(l.rows() == [[.agents], [.glance], [.topics], [.pinned], [.updates]])
    }

    @Test func draggingRemovingAndAdding() {
        var l = HomeLayout.standard
        l.move(.pinned, onto: .glance)
        #expect(l.widgets.first?.kind == .pinned && l.widgets[1].kind == .glance)
        l.move(.pinned, onto: .updates)
        #expect(l.widgets.last?.kind == .pinned, "dragged down, it takes the place of the one it is dropped on")
        l.step(.pinned, by: 1)
        #expect(l.widgets.last?.kind == .pinned, "there is nothing below the last one")
        l.remove(.topics)
        #expect(l.missing == [.topics])
        l.add(.topics); l.add(.topics)
        #expect(l.widgets.last == HomeWidget(.topics, .half) && l.missing.isEmpty)
    }

    @MainActor @Test func aLayoutIsSharedAndOnlySomeArrangeIt() throws {
        let ws = try fixture()
        #expect(ws.homeLayout(.workspace).isStandard)
        var l = HomeLayout.standard
        l.remove(.updates)
        ws.setHomeLayout(.workspace, l)
        #expect(ws.homeLayout(.workspace) == l && ws.homeLayout(.team("t1")).isStandard)
        ws.setHomeLayout(.workspace, .standard)
        #expect(ws.homeLayout(.workspace).isStandard && ws.rawRow("home_layouts", "home") == nil, "the standard one is not kept")

        let member = try fixture(role: "member")
        member.setHomeLayout(.workspace, l)
        #expect(member.homeLayout(.workspace).isStandard)
        #expect(!member.canArrangeHome(.workspace) && member.canArrangeHome(.team("t1")) && !member.canArrangeHome(.team("t2")))
    }

    /// A newer app's widget is skipped here, and still there after this app changes the page.
    @MainActor @Test func unknownWidgetsSurvive() throws {
        let ws = try fixture()
        ws.apply(ops: [Op(seq: 2, entity: "home_layouts", id: "home", kind: "upsert", data: ["id": "home", "widgets": [["kind": "weather", "width": "half"], ["kind": "glance", "width": "full"]]])])
        var l = ws.homeLayout(.workspace)
        #expect(l.rows() == [[.glance]])
        l.add(.topics)
        ws.setHomeLayout(.workspace, l)
        #expect(ws.homeLayout(.workspace).widgets.map(\.name) == ["weather", "glance", "topics"])
    }
}

@MainActor
struct HomeNumbersTests {
    @Test func aNumberOpensTheIssuesItCounts() throws {
        let ws = try fixture()
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(identifier: "UTC")!
        let now = Dates.parse("2026-12-30T03:00:00.000Z")!, monday = Dates.parse("2026-12-28T00:00:00.000Z")!
        func ids(_ m: HomeMetric, _ team: String? = nil) -> [String] { ws.homeIssues(m, team: team, weekStart: monday, now: now, calendar: utc).map(\.id) }
        #expect(ids(.open) == ["i5", "i2", "i1"] && ids(.open, "t1") == ["i2", "i1"])
        #expect(ids(.started) == ["i1"] && ids(.completed) == ["i3"])
        #expect(ids(.created, "t1") == ["i2"])
        #expect(ids(.overdue) == ["i1"] && ids(.dueSoon) == ["i2"])
    }

    @Test func readsTheServersAnswerAndKeepsIt() throws {
        let json = """
        {"team_id": null, "at": "2026-12-30T03:06:40.000Z", "week_start": "2026-12-28T00:00:00.000Z",
         "glance": {"open": 3, "started": 1, "overdue": 1, "due_soon": 1, "created": {"now": 2, "before": 5}, "completed": {"now": 4, "before": 4}},
         "activity": {"days": {"starts": ["2026-12-29T00:00:00.000Z", "2026-12-30T00:00:00.000Z"], "created": [[1, 2], [0, 0]], "completed": [[0, 4], [1, 0]]},
                      "weeks": {"starts": ["2026-12-28T00:00:00.000Z"], "created": [[1, 2]], "completed": [[1, 4]]}},
         "contributions": {"teams": [{"team_id": "t1", "completed": [1, 4], "created": [1, 2]}], "teams_total": 1},
         "agents": {"columns": [{"state": "working", "count": 0, "cards": []}, {"state": "waiting", "count": 1, "cards": [{"id": "agent:a1", "state": "waiting", "agent_id": "a1", "actor_id": "u1", "line": "Which one?", "issue": null, "project": null, "since": "2026-12-30T03:00:00.000Z", "need": {"person": "u1", "reason": "question"}}]}, {"state": "idle", "count": 4, "cards": []}, {"state": "closed", "count": 9, "cards": []}], "recheck_in": 60, "days": 30},
         "projects": {"total": 1, "in_trouble": 1, "rows": [{"id": "p1", "trouble": "off_track", "total": 4, "completed": 1, "started": 1}, {"id": "p2", "trouble": "on_fire", "total": 0, "completed": 0, "started": 0}]},
         "initiatives": [], "topics": [{"kind": "issue", "id": "i1", "score": 9, "comments": 1, "changes": 12, "people": 1, "agents": 2, "last_at": ""}], "documents": ["d1"], "updates": [{"kind": "project", "id": "u"}], "later": true}
        """
        let ws = try fixture()
        #expect(ws.keptHomeSummary(.workspace) == nil)
        ws.keepHomeSummary(.workspace, Data(json.utf8))
        let s = try #require(ws.keptHomeSummary(.workspace))
        #expect(s.glance.created.note == "3 fewer than by now last week" && s.glance.completed.note == "Same as by now last week")
        #expect(s.activity.days.highest == 4 && HomeSummary.Series.sum(s.activity.days.completed) == HomeSummary.Split(people: 1, agents: 4))
        #expect(s.projects.rows[0].trouble == .offTrack && s.projects.rows[0].fraction == 0.25 && s.projects.rows[1].trouble == nil, "an unknown trouble is none")
        #expect(s.topics[0].reason == "1 comment, 12 changes" && s.agents?.few().map(\.id) == ["agent:a1"] && s.agents?.column(.idle).count == 4)
        #expect(ws.keptHomeSummary(.team("t1")) == nil, "each page has its own")
        ws.meId = "u2"
        #expect(ws.keptHomeSummary(.workspace) == nil, "someone else's numbers are not mine")
    }

    @Test func asksAgainSoonAfterAChangeAndLessOnASlowServer() {
        #expect(!HomeRefresh.isDue(waited: 3, took: 0.02, changed: true, failed: false) && HomeRefresh.isDue(waited: 4, took: 0.02, changed: true, failed: false))
        #expect(!HomeRefresh.isDue(waited: 9, took: 0.5, changed: true, failed: false) && HomeRefresh.isDue(waited: 10, took: 0.5, changed: true, failed: false))
        #expect(!HomeRefresh.isDue(waited: 60, took: 0.02, changed: false, failed: false) && HomeRefresh.isDue(waited: 60, took: 0.02, changed: false, failed: false, recheck: 60))
        #expect( !HomeRefresh.isDue(waited: 20, took: 0.02, changed: true, failed: true))
    }
}

struct HomeAgentsTests {
    private func board(_ working: Int, _ waiting: Int) throws -> AgentBoard {
        let column = { (state: String, n: Int) in #"{"state":"\#(state)","count":\#(n),"cards":[\#((0..<n).map { #"{"id":"\#(state)\#($0)","state":"\#(state)"}"# }.joined(separator: ","))]}"# }
        return try JSONDecoder().decode(AgentBoard.self, from: Data(#"{"columns":[\#(column("working", working)),\#(column("waiting", waiting))]}"#.utf8))
    }

    @Test func agentsThatWaitAreNeverHidden() throws {
        #expect(try board(9, 9).few().map(\.id) == ["working0", "working1", "working2", "waiting0", "waiting1", "waiting2"])
        #expect(try board(9, 1).few().map(\.state) == [.working, .working, .working, .working, .working, .waiting])
        #expect(try board(1, 9).few().map(\.state) == [.working, .waiting, .waiting, .waiting, .waiting, .waiting])
        #expect(try board(0, 0).few().isEmpty)
    }

    @Test func aStateOpensTheBoardWithItsFilter() {
        #expect(AgentFilter(home: .workspace).isEmpty)
        let f = AgentFilter(home: .team("t1"), state: .waiting)
        #expect(f[.team] == ["t1"] && f[.state] == ["waiting"] && f.fields == [.team, .state])
    }
}

@MainActor
struct HomePinTests {
    @Test func aDropOrATextNamesSomething() throws {
        let ws = try fixture()
        #expect(ws.homePin(from: "tangent://document/d1") == .document("d1") && ws.homePin(from: "tangent://issue/TNG-2") == .issue("i2"))
        #expect(ws.homePin(from: "tng-1") == .issue("i1") && ws.homePin(from: "tangent-issues:i2,i1") == .issue("i2") && ws.homePin(from: "p1") == .project("p1"))
        #expect(ws.homePin(from: "https://figma.com/file/1") == .link("https://figma.com/file/1") && ws.homePin(from: "figma.com/a") == .link("https://figma.com/a"))
        for no in ["", "sync", "file:///etc/passwd", "javascript:alert(1)", "sam@example.com", "tangent://document/gone", "two words.com"] { #expect(ws.homePin(from: no) == nil, "\(no)") }
    }

    @Test func pinsWhatEveryReaderCanOpen() throws {
        let ws = try fixture()
        #expect(ws.homePinTrouble(.issue("i5"), home: .workspace) != nil && ws.homePinTrouble(.issue("i5"), home: .team("t2")) == nil)
        #expect(ws.homePinTrouble(.view("v2"), home: .workspace)?.contains("Share") == true && ws.homePinTrouble(.document("d2"), home: .workspace)?.contains("Only you") == true)
        let id = try #require(ws.addHomePin(.issue("i1"), home: .workspace))
        #expect(ws.pinnedResources(home: .workspace).map(\.id) == [id] && ws.homeTitle(ws.homeResources[id]!) == "Sync drops edits")
        #expect(ws.addHomePin(.issue("i1"), home: .workspace) == nil, "once per page")
        // A link that was only listed becomes pinned instead of a second one.
        let link = ws.addHomeLink(home: .workspace, url: "https://a.example.com")
        #expect(ws.addHomePin(.link("https://a.example.com"), home: .workspace) == link && ws.homeResources[link]?.pinned == true)
    }

    @Test func suggestsAFewOfEachKind() throws {
        let ws = try fixture()
        #expect(ws.homePinSuggestions("sync", home: .workspace) == [.document("d1"), .project("p1"), .view("v1"), .issue("i1")])
        #expect(ws.homePinSuggestions("", home: .workspace) == [.document("d1")])
        #expect(ws.homePinSuggestions("example.com/x", home: .workspace) == [.link("https://example.com/x")])
        #expect(ws.homePinSuggestions("Hush", home: .workspace).isEmpty)
    }
}
