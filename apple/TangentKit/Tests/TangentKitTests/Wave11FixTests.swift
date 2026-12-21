import Foundation
import CoreGraphics
import Testing
@testable import TangentKit

// Wave 11 fix pass: the client defects the verifiers found. Each test notes what failed before the fix.

// MARK: 1. Timeline: the drag a press starts, milestone selection, dependency routing

/// A 200 × 26 bar with diamonds inside it, one before its start, and none on its end.
private let bar = TimelineBarGeometry(width: 200, height: 26, milestones: [(id: "m1", x: 60), (id: "early", x: -30)])

@Test func aDragOnTheLinkCircleDrawsALinkNotABarMove() {
    // Before: the whole bar's high-priority drag took every press on the bar, the circle's
    // included, so this was a bar move (no hit test existed; the bar's gesture always won).
    #expect(bar.hit(CGPoint(x: 200, y: 13)) == .link)
    #expect(bar.hit(CGPoint(x: 195, y: 13)) == .link, "inside the bar, near its end")
    #expect(bar.hit(CGPoint(x: 207, y: 13)) == .link, "past the end, still on the circle")
    #expect(bar.hit(CGPoint(x: 200, y: 5)) == .link, "above the middle line, within reach")
    // Just out of the circle's reach: the bar.
    #expect(bar.hit(CGPoint(x: 190, y: 13)) == .bar)
    // A bar without the circle (no link possible) moves.
    #expect(TimelineBarGeometry(width: 200, height: 26, linkHandle: false).hit(CGPoint(x: 200, y: 13)) == .bar)
    #expect(TimelineBarGeometry(width: 200, height: 26, linkHandle: false).hit(CGPoint(x: 205, y: 13)) == .none)
}

@Test func aDragOnADiamondMovesTheMilestoneWhereverItSits() {
    // Before: a diamond inside the bar lost its drag to the bar (bar move instead).
    #expect(bar.hit(CGPoint(x: 60, y: 13)) == .milestone("m1"))
    #expect(bar.hit(CGPoint(x: 66, y: 10)) == .milestone("m1"), "anywhere on the diamond")
    #expect(bar.hit(CGPoint(x: 70, y: 13)) == .bar, "beside it")
    #expect(bar.hit(CGPoint(x: -30, y: 13)) == .milestone("early"), "before the bar's start")
    // A milestone on the target date sits on the circle: the diamond keeps its shape, the
    // circle gets what is nearer to it.
    let onEnd = TimelineBarGeometry(width: 200, height: 26, milestones: [(id: "end", x: 200)])
    #expect(onEnd.hit(CGPoint(x: 200, y: 13)) == .milestone("end"))
    let nearEnd = TimelineBarGeometry(width: 200, height: 26, milestones: [(id: "late", x: 192)])
    #expect(nearEnd.hit(CGPoint(x: 193, y: 13)) == .milestone("late"))
    #expect(nearEnd.hit(CGPoint(x: 202, y: 13)) == .link)
}

@Test func theRestOfTheBarMovesItAndOutsideNothingStarts() {
    #expect(bar.hit(CGPoint(x: 100, y: 13)) == .bar)
    #expect(bar.hit(CGPoint(x: 0, y: 13)) == .bar, "left edge")
    #expect(bar.hit(CGPoint(x: 100, y: 0)) == .bar, "top edge")
    #expect(bar.hit(CGPoint(x: 100, y: 26)) == .bar, "bottom edge")
    #expect(bar.hit(CGPoint(x: 100, y: 27)) == .none)
    #expect(bar.hit(CGPoint(x: -3, y: 13)) == .none)
    #expect(bar.hit(CGPoint(x: 215, y: 13)) == .none, "the labels after the bar")
}

@Test func milestonesAreSelectedWithShiftOrCommandAndDragTogether() {
    var sel: Set<String> = []
    sel = MilestoneSelection.click(sel, "a", extend: true)
    sel = MilestoneSelection.click(sel, "b", extend: true)
    #expect(sel == ["a", "b"])
    #expect(MilestoneSelection.click(sel, "c", extend: false) == ["a", "b"], "a plain click opens the project")
    #expect(MilestoneSelection.click(sel, "a", extend: true) == ["b"], "again: deselects")
    // Dragging a selected one moves the selection; an unselected one moves alone, or with ⇧
    // every dated milestone of its project.
    #expect(MilestoneSelection.dragSet(sel, "b", all: ["x", "y"], shift: false) == ["a", "b"])
    #expect(MilestoneSelection.dragSet(sel, "x", all: ["x", "y"], shift: false) == ["x"])
    #expect(MilestoneSelection.dragSet(sel, "x", all: ["x", "y"], shift: true) == ["x", "y"])
    #expect(MilestoneSelection.pruned(sel, existing: ["b"]) == ["b"])
}

/// Two rows 40 points apart with 26-point bars, as the timeline lays them out.
private func row(_ i: Int, x: CGFloat, w: CGFloat) -> CGRect { CGRect(x: x, y: 47 + CGFloat(i) * 40, width: w, height: 26) }

@Test func aViolatedDependencyGoesAroundTheBarsNotBackOverThem() throws {
    // Blocker ends at 300; the blocked project starts at 150, before it ends.
    let blocker = row(0, x: 100, w: 200), blocked = row(1, x: 150, w: 120)
    let r = DependencyRoute.route(from: blocker, to: blocked)
    // Before: one bezier from (300, 60) to (150, 100) whose control points (348, 60) and
    // (102, 100) swept it back across both bars; the route did not exist.
    #expect(!r.isCurve)
    #expect(r.start == CGPoint(x: 300, y: 60) && r.end == CGPoint(x: 150, y: 100))
    #expect(!r.crosses(blocker) && !r.crosses(blocked))
    // Straight runs only, out of the blocker to the right, into the blocked bar from the left,
    // along the gap between the two rows.
    for (a, b) in r.segments { #expect(a.x == b.x || a.y == b.y) }
    #expect(r.points[1].x > blocker.maxX && r.points[r.points.count - 2].x < blocked.minX)
    #expect(r.points[2].y == 80, "the middle of the 14-point gap")
    // Blocked above the blocker: the lane is the gap under the blocked bar.
    let up = DependencyRoute.route(from: row(2, x: 100, w: 200), to: row(0, x: 120, w: 60))
    #expect(!up.crosses(row(2, x: 100, w: 200)) && !up.crosses(row(0, x: 120, w: 60)))
    #expect(up.points[2].y == row(0, x: 120, w: 60).maxY + 7)
    // Several rows down: it still keeps off both bars, and off a bar that starts later in
    // between them.
    let far = DependencyRoute.route(from: row(0, x: 100, w: 200), to: row(3, x: 80, w: 100))
    #expect(!far.crosses(row(0, x: 100, w: 200)) && !far.crosses(row(3, x: 80, w: 100)) && !far.crosses(row(2, x: 320, w: 50)))
    // A forward dependency stays a curve from end to start.
    let fwd = DependencyRoute.route(from: blocker, to: row(1, x: 340, w: 60))
    #expect(fwd.isCurve && fwd.points == [CGPoint(x: 300, y: 60), CGPoint(x: 340, y: 100)])
}

@MainActor
private func milestoneFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 0]],
        "projects": [["id": "api", "name": "API", "status": "started", "team_ids": ["t1"], "start_date": "2027-01-04", "target_date": "2027-01-29"]],
        "milestones": [
            ["id": "m1", "project_id": "api", "name": "Alpha", "target_date": "2027-01-15", "sort_order": 1, "description": "First cut"],
            ["id": "m2", "project_id": "api", "name": "Beta", "target_date": "2027-01-22", "sort_order": 2],
            ["id": "m3", "project_id": "api", "name": "GA", "sort_order": 3],
        ],
        "issues": [["id": "i1", "team_id": "t1", "number": 1, "title": "Ship", "state_id": "s1", "project_id": "api", "milestone_id": "m1", "sort_order": 1]],
    ], seq: 1)
    return ws
}

@MainActor @Test func deletingSelectedMilestonesIsOneStepUndoBringsBack() throws {
    let ws = try milestoneFixture()
    ws.deleteMilestones(["m1", "m2", "gone"])
    #expect(ws.milestones["m1"] == nil && ws.milestones["m2"] == nil && ws.milestones["m3"] != nil)
    // The server takes the issue out of the deleted milestone (and records it).
    ws.overwriteLocal(entity: Issue.entity, id: "i1", ["milestone_id": .null])
    #expect(ws.issues["i1"]?.milestoneId == nil)
    // Before: there was no undo for a milestone delete (`deleteMilestone` pushed nothing), so
    // this was nil.
    #expect(ws.undo() == "Undo delete of 2 milestones")
    let a = try #require(ws.milestones["m1"])
    #expect(a.name == "Alpha" && a.targetDate == "2027-01-15" && a.description == "First cut" && a.sortOrder == 1)
    #expect(ws.milestones["m2"]?.targetDate == "2027-01-22")
    #expect(ws.issues["i1"]?.milestoneId == "m1", "its issue is back in it")
    #expect(ws.undo() == nil)
}

// MARK: 2. Agent capabilities

@MainActor
private func agentsFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [
            ["id": "u1", "name": "Maya Chen"],
            ["id": "a-both", "name": "Both", "kind": "system", "agent": ["teams": .null, "mentionable": true, "assignable": true]],
            ["id": "a-mention", "name": "Mention only", "kind": "system", "agent": ["teams": .null, "mentionable": true, "assignable": false]],
            ["id": "a-assign", "name": "Assign only", "kind": "system", "agent": ["teams": .null, "mentionable": false, "assignable": true]],
            // A server from before the capabilities: both.
            ["id": "a-old", "name": "Old server", "kind": "system", "agent": ["teams": .null]],
        ],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"]],
    ], seq: 1)
    return ws
}

@MainActor @Test func theMentionPickerOffersMentionableAgentsAndDelegateAssignableOnes() throws {
    let ws = try agentsFixture()
    // Before: both lists held all four agents.
    #expect(ws.mentionableAgents.map(\.name) == ["Both", "Mention only", "Old server"])
    #expect(AgentSessionRules.agents(Array(ws.users.values), team: "t1").map(\.name) == ["Assign only", "Both", "Old server"])
    #expect(ws.agentUsers.count == 4, "every installed agent still shows as one (filters, profiles)")
    // People and the mentionable agents feed the editor's @ list.
    #expect(MarkdownEditing.people(ws.sortedUsers + ws.mentionableAgents, matching: "").map(\.name).contains("Assign only") == false)
}

// MARK: 3. Webhooks

private func hook(_ id: String, url: String, team: String? = nil, types: [String] = ["Issue"], failures: Int = 0, streak: Int? = nil, app: String? = nil) -> Webhook {
    Webhook(id: id, label: nil, url: url, secret: "s", enabled: true, allPublicTeams: team == nil, resourceTypes: types,
            team: team.map { Webhook.TeamRef(id: $0, key: "TNG", name: "Tangent") }, createdAt: "2026-12-09T00:00:00Z",
            failures: (0..<failures).map { Webhook.Failure(id: "f\($0)", createdAt: "2026-12-09T00:00:00Z", executionId: "e\($0)", httpStatus: 500, responseOrError: nil) },
            consecutiveFailures: streak, appClientId: app)
}

@Test func oauthAppWebhooksAreNotListedOrCounted() {
    let own = (0..<45).map { hook("w\($0)", url: "https://w.example/\($0)") }
    let apps = (0..<5).map { hook("app\($0)", url: "https://app.example/\($0)", app: "client-\($0)") }
    #expect(WebhookRules.listed(own + apps).count == 45)
    // Before: "A workspace can have at most 50 webhooks" (the apps' five counted).
    #expect(WebhookRules.problem(label: "", url: "https://h.example/new", types: ["Issue"], teamId: nil, existing: own + apps) == nil)
    // An app's URL doesn't block the same URL for an admin's webhook.
    #expect(WebhookRules.problem(label: "", url: "https://app.example/0", types: ["Issue"], teamId: nil, existing: apps) == nil)
}

@Test func theFailureBadgeShowsTheCurrentStreak() {
    // Before: the badge read "5 failures" from the failure list, even after deliveries recovered.
    #expect(hook("a", url: "https://h.example/x", failures: 5, streak: 2).failureBadge == "2 failures in a row")
    #expect(hook("a", url: "https://h.example/x", failures: 5, streak: 1).failureBadge == "1 failure")
    #expect(hook("a", url: "https://h.example/x", failures: 5, streak: 0).failureBadge == nil, "the last delivery worked")
    // A server without the streak: the listed failures.
    #expect(hook("a", url: "https://h.example/x", failures: 3).failureBadge == "3 failures")
    #expect(hook("a", url: "https://h.example/x").failureBadge == nil)
}

@Test func aTeamWebhookNeedsATeamResourceType() {
    // Before: nil (accepted), and the webhook could never fire.
    #expect(WebhookRules.problem(label: "", url: "https://h.example/x", types: ["User", "Initiative"], teamId: "t", existing: [])?.hasPrefix("A team webhook never receives Initiatives, Users") == true)
    #expect(WebhookRules.problem(label: "", url: "https://h.example/x", types: ["User", "Issue"], teamId: "t", existing: []) == nil)
    #expect(WebhookRules.problem(label: "", url: "https://h.example/x", types: ["User"], teamId: nil, existing: []) == nil, "all public teams get them")
}

@Test func webhooksDecodeWithAndWithoutTheNewerFields() throws {
    let base = #"{"id":"w","label":null,"url":"https://h.example/x","secret":"s","enabled":true,"allPublicTeams":true,"resourceTypes":["Issue"],"team":null,"createdAt":"2026-12-09T00:00:00Z","failures":[]"#
    let old = try JSONDecoder().decode(Webhook.self, from: Data((base + "}").utf8))
    #expect(old.consecutiveFailures == nil && !old.isAppWebhook)
    let new = try JSONDecoder().decode(Webhook.self, from: Data((base + #","consecutiveFailures":4,"appClientId":"c1"}"#).utf8))
    #expect(new.consecutiveFailures == 4 && new.isAppWebhook)
}

// MARK: 4. Export link when it wasn't emailed (IMP-01)

@Test func theExportLinkShowsWhenTheServerCouldNotEmailIt() throws {
    let notEmailed = try JSONDecoder().decode(WorkspaceExportResult.self, from: Data(#"""
    {"id":"x1","rows":43,"teams":2,"includePrivate":false,"emailedTo":null,"link":"http://127.0.0.1:7979/api/exports/x1/download?token=t","expiresAt":"2026-12-10T06:00:00Z","notEmailed":"not_configured"}
    """#.utf8))
    let status = WorkspaceExportStatus(result: notEmailed, error: nil)
    // Before: the page had only the summary ("…so here is the link…") and no link at all.
    #expect(status.link?.absoluteString == "http://127.0.0.1:7979/api/exports/x1/download?token=t")
    #expect(status.detail == "Export of 43 issues from 2 teams is ready. Email isn't set up on this server, so here is the link; it works for 12 hours.")
    // Emailed: no link on the page.
    var emailed = notEmailed
    (emailed.emailedTo, emailed.notEmailed) = ("admin@tangent.local", nil)
    #expect(WorkspaceExportStatus(result: emailed, error: nil).link == nil)
    // A failure shows its message and no link.
    #expect(WorkspaceExportStatus(result: nil, error: "Only admins can export") == WorkspaceExportStatus(result: nil, error: "Only admins can export"))
    #expect(WorkspaceExportStatus(result: nil, error: "Only admins can export").link == nil)
}

// MARK: 5. Initiative export (IMP-03)

@MainActor
private func initiativesFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin"], ["id": "u2", "name": "Ola Berg"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"]],
        "projects": [
            ["id": "p1", "name": "Sync", "status": "started", "team_ids": ["t1"], "sort_order": 1],
            ["id": "p2", "name": "Docs", "status": "planned", "team_ids": ["t1"], "sort_order": 2],
        ],
        "initiatives": [
            ["id": "i1", "name": "Ship apps", "status": "active", "priority": 1, "owner_id": "u1", "sort_order": 3, "created_at": "2026-10-01T00:00:00.000Z"],
            ["id": "i2", "name": "Mobile", "status": "active", "priority": 3, "owner_id": "u2", "sort_order": 2, "created_at": "2026-11-01T00:00:00.000Z"],
            ["id": "i3", "name": "Community", "status": "planned", "priority": 2, "owner_id": "u2", "sort_order": 1, "created_at": "2026-09-01T00:00:00.000Z"],
        ],
        "initiative_projects": [
            ["id": "l1", "initiative_id": "i1", "project_id": "p1", "sort_order": 1],
            ["id": "l2", "initiative_id": "i1", "project_id": "p2", "sort_order": 2],
        ],
        "views": [
            ["id": "ola", "name": "Ola's", "kind": "initiatives", "shared": true, "owner_id": "u1",
             "filters": ["match": "all", "conditions": [["field": "owner", "op": "in", "values": ["u2"]]]], "display": ["ordering": "priority"]],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func anInitiativeExportsAloneOrWithItsProjects() throws {
    let ws = try initiativesFixture()
    // Before: no single-initiative export existed; the page offered nothing.
    let one = try ws.exportInitiative("i1", role: .member).get()
    #expect(one.rows == 1 && one.fileName.hasPrefix("ship-apps-"))
    #expect(one.csv.contains("Ship apps") && one.csv.contains("\"Sync, Docs\"") && !one.csv.contains("Mobile"))
    let projects = try ws.exportInitiativeProjects("i1", role: .member).get()
    #expect(projects.kind == .projects && projects.rows == 2 && projects.fileName.hasPrefix("ship-apps-projects-"))
    #expect(ws.exportInitiative("i1", role: .guest) == .failure(.guestsCannotExport))
    #expect(ws.exportInitiativeProjects("i2", role: .member) == .failure(.nothingToExport), "no projects")
}

@MainActor @Test func theInitiativesExportFollowsTheOpenViewAndTheSelection() throws {
    let ws = try initiativesFixture()
    // The Active section, as before.
    #expect(ws.initiativesToExport(section: .active, arranged: nil, selection: []).map(\.name) == ["Ship apps", "Mobile"])
    // Ola's view: her initiatives, by priority. Before: the export took the Active section
    // ("Ship apps, Mobile") whatever view was open.
    let arranged = ws.initiativesListed(viewId: "ola", filter: InitiativeFilter(), ordering: .priority, reverse: false)
    #expect(ws.initiativesToExport(section: .active, arranged: arranged, selection: []).map(\.name) == ["Community", "Mobile"])
    // With an unsaved filter on top of it.
    var f = InitiativeFilter()
    f.toggle(.initiativeStatus, "planned")
    #expect(ws.initiativesListed(viewId: "ola", filter: f, ordering: .priority, reverse: false).map(\.name) == ["Community"])
    // A selection exports only the selected, in the page's order.
    #expect(ws.initiativesToExport(section: .active, arranged: arranged, selection: ["i2", "i3"]).map(\.name) == ["Community", "Mobile"])
    #expect(ws.initiativesToExport(section: .active, arranged: nil, selection: ["i2"]).map(\.name) == ["Mobile"])
    let csv = try ws.exportInitiatives(ws.initiativesToExport(section: .active, arranged: arranged, selection: []), role: .admin).get()
    #expect(csv.rows == 2)
}

// MARK: 6. ⌘P prints only an issue the page shows

@Test func printTakesTheOpenOrListedIssueNeverAStaleFocus() {
    let visible = ["a", "b", "c"]
    #expect(PrintTarget.issue(openIssueId: "z", pageListsIssues: false, selection: [], focusedIssueId: "b", visibleIssueIds: []) == "z", "an open issue, on any page")
    #expect(PrintTarget.issue(openIssueId: nil, pageListsIssues: true, selection: [], focusedIssueId: "b", visibleIssueIds: visible) == "b")
    #expect(PrintTarget.issue(openIssueId: nil, pageListsIssues: true, selection: ["c"], focusedIssueId: "b", visibleIssueIds: visible) == "c")
    #expect(PrintTarget.issue(openIssueId: nil, pageListsIssues: true, selection: ["a", "c"], focusedIssueId: "b", visibleIssueIds: visible) == nil, "several selected")
    // Before: a document page (or a project overview) with a focus left from the list printed
    // that issue (`targetIssueIds` fell back to `focusedIssueId`).
    #expect(PrintTarget.issue(openIssueId: nil, pageListsIssues: false, selection: [], focusedIssueId: "b", visibleIssueIds: visible) == nil)
    // A focus or selection the list doesn't show any more.
    #expect(PrintTarget.issue(openIssueId: nil, pageListsIssues: true, selection: [], focusedIssueId: "gone", visibleIssueIds: visible) == nil)
    #expect(PrintTarget.issue(openIssueId: nil, pageListsIssues: true, selection: ["gone"], focusedIssueId: nil, visibleIssueIds: visible) == nil)
    // ⌥⌘C copies several selected issues, under the same rule.
    #expect(PrintTarget.issues(openIssueId: nil, pageListsIssues: true, selection: ["a", "c"], focusedIssueId: "b", visibleIssueIds: visible) == ["a", "c"])
    #expect(PrintTarget.issues(openIssueId: nil, pageListsIssues: false, selection: [], focusedIssueId: "b", visibleIssueIds: visible) == [])
}
