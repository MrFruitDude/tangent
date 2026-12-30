import Foundation
import Testing
@testable import TangentKit

private func entries(_ json: String) throws -> [AgentActivityEntry] {
    try JSONDecoder().decode([AgentActivityEntry].self, from: Data(json.utf8))
}

private func entry(_ seq: Int, _ agent: String, _ target: String, at: String = "2026-12-29T10:00:00.000Z", _ more: String = #""kind":"created","entity":"comments","excerpt":"Hi""#) -> String {
    #"{"seq":\#(seq),"at":"\#(at)","actor_id":"u1","agent_id":"\#(agent)","target":{"entity":"issues","id":"\#(target)","title":"Ship it","identifier":"ENG-1","team_id":"t1"},\#(more)}"#
}

@MainActor @Test func agentStepsReadAsSentences() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Sam Ito", "active": true]],
        "teams": [["id": "t1", "key": "ENG", "name": "Engineering"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1], ["id": "s2", "team_id": "t1", "name": "Done", "type": "completed", "position": 2]],
    ], seq: 1)
    let list = try entries("[" + [
        entry(9, "a1", "i1", #""kind":"created","entity":"comments","reply":true,"excerpt":"Fixed.""#),
        entry(8, "a1", "i1", #""kind":"changed","entity":"issues","changes":[{"field":"state_id","from":"s1","to":"s2"},{"field":"assignee_id","from":null,"to":"u1"}]"#),
        entry(7, "a1", "i1", #""kind":"changed","entity":"issues","changes":[{"field":"description"}]"#),
        entry(6, "a1", "i1", #""kind":"changed","entity":"issues","changes":[{"field":"description"}]"#),
        entry(5, "a1", "i1", #""kind":"created","entity":"issues""#),
    ].joined(separator: ",") + "]")
    let groups = AgentActivityFeed.groups(list)
    #expect(groups.count == 1 && groups[0].id == 5 && groups[0].newest.seq == 9)
    let steps = ws.steps(groups[0])
    // Sam's agent assigning Sam is not Sam assigning themselves.
    #expect(steps.map(\.text) == ["Created the issue", "Updated the description", "Changed status from Todo to Done", "Assigned to Sam Ito", "Replied"])
    #expect(steps.last?.excerpt == "Fixed." && Set(steps.map(\.id)).count == steps.count)
    let update = try entries(#"[{"seq":3,"at":"2026-12-29T10:00:00.000Z","actor_id":"u1","agent_id":"a1","kind":"created","entity":"project_updates","health":"at_risk","target":{"entity":"projects","id":"p1","title":"Sync","update_id":"pu"}}]"#)
    #expect(ws.steps(update[0]) == ["Posted an update: At risk"])
}

@Test func agentStepsAreGroupedByAgentThingAndTime() throws {
    let list = try entries("[" + [
        entry(9, "a1", "i1"), entry(8, "a2", "i1"), entry(7, "a1", "i1"), entry(6, "a1", "i2"),
        entry(5, "a1", "i2", at: "2026-12-29T09:00:00.000Z"),
    ].joined(separator: ",") + "]")
    #expect(AgentActivityFeed.groups(list).map(\.id) == [9, 8, 7, 6, 5])
    #expect(AgentActivityFeed.agents(list).map(\.seq) == [9, 8])
}

@Test func readingTheFeedAgainLeavesNoGap() throws {
    let old = try entries("[\(entry(9, "a1", "i1")),\(entry(8, "a1", "i1")),\(entry(3, "a1", "i1"))]")
    let page = AgentActivityPage(entries: try entries("[\(entry(12, "a1", "i1")),\(entry(9, "a1", "i1"))]"), next: 9)
    // 8 is older than the page, so it stays.
    #expect(AgentActivityFeed.refreshed(old, with: page)?.map(\.seq) == [12, 9, 8, 3])
    let far = AgentActivityPage(entries: try entries("[\(entry(40, "a1", "i1"))]"), next: 40)
    #expect(AgentActivityFeed.refreshed(old, with: far) == nil)
}

@Test func anAgentsPageStaysAmongTheOthers() throws {
    let recent = AgentActivityFeed.agents(try entries("[" + [entry(9, "a1", "i1"), entry(8, "a2", "i1")].joined(separator: ",") + "]"))
    let older = try entries("[" + entry(3, "a3", "i1") + "]")[0]
    #expect(AgentActivityFeed.agents(recent, showing: "a3", its: older).map(\.who) == ["a3", "a1", "a2"])
    // Already there, nobody chosen, or its activity not read yet: as they were.
    #expect(AgentActivityFeed.agents(recent, showing: "a2", its: recent[1]).map(\.who) == ["a1", "a2"])
    #expect(AgentActivityFeed.agents(recent, showing: nil, its: older).map(\.who) == ["a1", "a2"])
    #expect(AgentActivityFeed.agents(recent, showing: "a3", its: recent[0]).map(\.who) == ["a1", "a2"])
}
