import Foundation
import Testing
@testable import TangentKit

// Defects wave 5's verifiers found in the client. Each test fails without its fix. The priority-order drop (PROP-06) is in
// BoardInteractionTests.

@MainActor
private func fixture(members: [Row] = []) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    var entities: [String: [Row]] = [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Jonas Weber"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 3, "triage_enabled": true, "default_template_id": "tm", "nonmember_template_id": "tn"]],
        "workflow_states": [
            ["id": "s-tri", "team_id": "t1", "name": "Triage", "type": "triage", "position": 0],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 2],
        ],
        "templates": [["id": "tm", "name": "Member", "team_id": "t1"], ["id": "tn", "name": "Outsider", "team_id": "t1"]],
        "issues": [
            ["id": "a", "team_id": "t1", "number": 1, "title": "Alpha", "state_id": "s-todo", "priority": 2, "sort_order": 30],
            ["id": "b", "team_id": "t1", "number": 2, "title": "Beta", "state_id": "s-tri", "priority": 3, "sort_order": 20],
            ["id": "c", "team_id": "t1", "number": 3, "title": "Gamma", "state_id": "s-prog", "priority": 1, "sort_order": 10],
        ],
        "notifications": [
            ["id": "n1", "user_id": "u1", "actor_id": "u2", "kind": "assigned", "issue_id": "a", "created_at": "2026-12-08T12:00:00.000Z"],
            ["id": "n2", "user_id": "u1", "actor_id": "u2", "kind": "comment", "issue_id": "b", "created_at": "2026-12-08T11:00:00.000Z"],
            ["id": "n3", "user_id": "u1", "actor_id": "u2", "kind": "mention", "issue_id": "c", "created_at": "2026-12-08T10:00:00.000Z"],
            ["id": "n4", "user_id": "u1", "kind": "reminder", "created_at": "2026-12-08T09:00:00.000Z"],
        ],
    ]
    if !members.isEmpty { entities["team_members"] = members }
    ws.replaceAll(entities: entities, seq: 1)
    ws.meId = "u1"
    return ws
}

// MARK: 2. Find in view and an open issue

@Test func escapeClosesTheOpenIssueBeforeFindInView() {
    #expect(Workspace.escapeStep(peekOpen: false, issueOpen: true, findOpen: true) == .closeIssue)
    #expect(Workspace.escapeStep(peekOpen: false, issueOpen: false, findOpen: true) == .closeFind)
    #expect(Workspace.escapeStep(peekOpen: true, issueOpen: true, findOpen: true) == .closePeek)
    #expect(Workspace.escapeStep(peekOpen: false, issueOpen: false, findOpen: false) == .none)
}

// MARK: 3. Keyboard reorder reports whether anything moved

@MainActor
@Test func keyboardReorderSaysWhenNothingMoved() throws {
    let ws = try fixture()
    let d = DisplayOptions(grouping: .none, ordering: .manual)
    let sections = ws.sections(IssueFilter(teamId: "t1"), display: d)
    #expect(sections[0].issues.map(\.id) == ["a", "c"], "b is in triage")
    let before = ws.revision
    #expect(ws.reorder(["a"], in: sections, .up) == false, "already first: the key falls through")
    #expect(ws.reorder(["a"], in: sections, .top) == false)
    #expect(ws.reorder([], in: sections, .down) == false)
    #expect(ws.revision == before)
    #expect(ws.reorder(["a"], in: sections, .down) == true)
    #expect(ws.sections(IssueFilter(teamId: "t1"), display: d)[0].issues.map(\.id) == ["c", "a"])
}

// MARK: 4. Search recents belong to one account

@MainActor
@Test func connectingAsAnotherAccountClearsSearchRecents() throws {
    let ws = try fixture()
    let sync = SyncEngine(workspace: ws)
    let first = ServerConfig(url: URL(string: "http://127.0.0.1:1")!, token: "first")
    ws.store.setMeta("account", SyncEngine.account(first))
    ws.recents.recordSearch("billing bug")
    ws.recents.recordView("a")
    // The same account keeps them.
    sync.connect(first)
    sync.disconnect()
    #expect(ws.recents.searches == ["billing bug"])
    #expect(ws.recents.issueIds == ["a"])
    // Another token (someone else on the same server): wiped, on disk too.
    sync.connect(ServerConfig(url: URL(string: "http://127.0.0.1:1")!, token: "second"))
    sync.disconnect()
    #expect(ws.recents.searches.isEmpty)
    #expect(ws.recents.issueIds.isEmpty)
    let reopened = SearchRecents(store: ws.store)
    #expect(reopened.searches.isEmpty && reopened.issueIds.isEmpty)
}

// MARK: 5. Search counts every match

@MainActor
@Test func searchTotalCountsEveryMatchPastTheCap() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    let n = Workspace.searchCap + 7
    ws.replaceAll(entities: [
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": .number(Double(n))]],
        "workflow_states": [["id": "s", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "issues": (1...n).map { ["id": .string("i\($0)"), "team_id": "t1", "number": .number(Double($0)), "title": .string("Sync stall \($0)"), "state_id": "s"] },
    ], seq: 1)
    let found = ws.searchIssues("sync")
    // The tab title shows `total` (what AppModel's search already counted), not `hits.count`.
    #expect(found.hits.count == Workspace.searchCap)
    #expect(found.total == n)
    #expect(found.capped)
}

// MARK: 6. Inbox keys act on the selected notification's issue

@MainActor
@Test func inboxKeysActOnTheSelectedNotificationsIssue() throws {
    let ws = try fixture()
    #expect(InboxIssueKey(key: "s", shift: false) == .status)
    #expect(InboxIssueKey(key: "p", shift: false) == .priority)
    #expect(InboxIssueKey(key: "a", shift: false) == .assignee)
    #expect(InboxIssueKey(key: "l", shift: false) == .labels)
    #expect(InboxIssueKey(key: "s", shift: true) == .subscription)
    #expect(InboxIssueKey(key: "p", shift: true) == nil)
    #expect(InboxIssueKey(key: "u", shift: false) == nil)
    // The row menu's hints are these keys.
    #expect(InboxIssueKey.allCases.map(\.hint) == ["S", "P", "A", "L", "⇧S"])
    #expect(ws.inboxIssue(selected: "n2") == "b")
    #expect(ws.inboxIssue(selected: "n4") == nil, "a reminder without an issue")
    #expect(ws.inboxIssue(selected: nil) == nil)
    #expect(ws.inboxIssue(selected: "missing") == nil)
}

// MARK: 7. The native row menu shows the preview's hints and times

@Test func inboxMenuLabelsShowKeysAndPresetTimes() {
    let read = MenuItemLabel(title: "Mark as read", shortcut: "U", submenu: false)
    #expect(read.title == "Mark as read" && read.key == .character("u") && !read.shift && read.hint == "U")
    let sub = MenuItemLabel(title: "Subscribe to issue", shortcut: "⇧S", submenu: false)
    #expect(sub.key == .character("s") && sub.shift && sub.hint == "⇧S")
    let delete = MenuItemLabel(title: "Delete notification", shortcut: "⌫", submenu: false)
    #expect(delete.key == .delete && delete.hint == "⌫")
    // A submenu can't carry a key equivalent: the key is in its title, in both renderings.
    let status = MenuItemLabel(title: "Status", shortcut: "S", submenu: true)
    #expect(status.title == "Status (S)" && status.key == nil && status.hint == nil)
    // A preset's time is part of the title.
    let later = MenuItemLabel(title: "Later today", shortcut: "Today 18:00", submenu: false)
    #expect(later.title == "Later today · Today 18:00" && later.key == nil && later.hint == nil)
    #expect(MenuItemLabel(title: "Custom…", shortcut: nil, submenu: false) == MenuItemLabel(title: "Custom…", shortcut: "", submenu: false))
}

// MARK: 8. Natural time late in the day and at the weekend

private let utc: Calendar = {
    var c = Calendar(identifier: .gregorian)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()
private func at(_ s: String) -> Date { Dates.parse(s)! }
private func parse(_ s: String, _ now: String) -> Date? { NaturalTime.parse(s, now: at(now), calendar: utc) }

@Test func naturalTimeNeverMovesTodayPhrasesToTomorrow() {
    // Tuesday 8 December 2026.
    #expect(parse("later today", "2026-12-08T14:30:00.000Z") == at("2026-12-08T18:00:00.000Z"))
    #expect(parse("later today", "2026-12-08T19:00:00.000Z") == at("2026-12-08T22:00:00.000Z"), "in 3 hours")
    #expect(parse("later today", "2026-12-08T21:30:00.000Z") == nil, "would be tomorrow")
    #expect(parse("tonight", "2026-12-08T15:00:00.000Z") == at("2026-12-08T20:00:00.000Z"))
    #expect(parse("tonight", "2026-12-08T21:00:00.000Z") == at("2026-12-08T22:00:00.000Z"), "in an hour")
    #expect(parse("tonight", "2026-12-08T23:30:00.000Z") == nil, "would be tomorrow")
    // The presets agree: no "Later today" once it would be tomorrow.
    let late = NaturalTime.presets(now: at("2026-12-08T21:30:00.000Z"), calendar: utc)
    #expect(!late.map(\.title).contains("Later today"))
    #expect(late.allSatisfy { $0.date > at("2026-12-08T21:30:00.000Z") })
}

@Test func naturalTimeThisWeekendOnAWeekendDay() {
    // Saturday 12 and Sunday 13 December 2026.
    #expect(parse("this weekend", "2026-12-08T14:30:00.000Z") == at("2026-12-12T09:00:00.000Z"), "a weekday: the coming Saturday")
    #expect(parse("this weekend", "2026-12-12T08:00:00.000Z") == at("2026-12-12T09:00:00.000Z"))
    #expect(parse("this weekend", "2026-12-12T14:30:00.000Z") == at("2026-12-13T09:00:00.000Z"), "Saturday afternoon: Sunday")
    #expect(parse("this weekend 5pm", "2026-12-12T14:30:00.000Z") == at("2026-12-12T17:00:00.000Z"))
    #expect(parse("weekend", "2026-12-13T08:00:00.000Z") == at("2026-12-13T09:00:00.000Z"))
    #expect(parse("this weekend", "2026-12-13T14:30:00.000Z") == nil, "Sunday afternoon: this weekend is over, not next week's")
}

// MARK: 9. Snoozing the open notification moves the selection

@MainActor
@Test func snoozingTheSelectedNotificationSelectsTheNextRow() throws {
    let ws = try fixture()
    func rows() -> [InboxEntry] { ws.inboxSections().flatMap(\.entries) }
    let before = rows()
    #expect(before.map(\.id) == ["n1", "n2", "n3", "n4"])
    ws.snoozeNotifications(["n2"], until: Date().addingTimeInterval(86_400))
    // The snooze really lands (it used to resolve to the triage overload and do nothing).
    #expect(ws.notifications["n2"]?.snoozedUntil != nil)
    #expect(Workspace.inboxSelection(before: before, after: rows(), selection: "n2") == "n3", "the next row")
    // Another row's snooze keeps the selection.
    let mid = rows()
    ws.snoozeNotifications(["n1"], until: Date().addingTimeInterval(86_400))
    #expect(Workspace.inboxSelection(before: mid, after: rows(), selection: "n3") == "n3")
    // The last row: the one before it.
    let end = rows()
    ws.snoozeNotifications(["n4"], until: Date().addingTimeInterval(86_400))
    #expect(Workspace.inboxSelection(before: end, after: rows(), selection: "n4") == "n3")
    // Nothing left: nothing selected (the pane clears).
    let last = rows()
    ws.snoozeNotifications(["n3"], until: Date().addingTimeInterval(86_400))
    #expect(rows().isEmpty)
    #expect(Workspace.inboxSelection(before: last, after: rows(), selection: "n3") == nil)
}

// MARK: 10. Tabs have no "Make personal"

@MainActor
@Test func viewTabsOfferNoSharingToggle() throws {
    let ws = try fixture()
    let plain = ws.createView(name: "Mine", filters: "{}", display: "{}")
    let pinned = ws.createProjectView(name: "Launches", filter: ProjectFilter())
    let unpinned = ws.createProjectView(name: "Drafts", filter: ProjectFilter(), pinned: false)
    ws.patchLocal(entity: SavedView.entity, id: plain, ["project_id": "p1"])
    let tab = plain
    let issueView = ws.createView(name: "Open bugs", filters: "{}", display: "{}")
    #expect(ws.views[tab]!.isTab && !ws.views[tab]!.offersSharingToggle(for: "u1"), "a project tab")
    #expect(ws.views[pinned]!.isTab && !ws.views[pinned]!.offersSharingToggle(for: "u1"), "a Projects-page tab")
    #expect(!ws.views[unpinned]!.isTab && ws.views[unpinned]!.offersSharingToggle(for: "u1"))
    #expect(ws.views[issueView]!.offersSharingToggle(for: "u1"))
    #expect(!ws.views[issueView]!.offersSharingToggle(for: "u2"), "only the owner")
}

// MARK: 11. A breakdown row replaces the Issues tab's filters

@Test func breakdownRowFiltersByExactlyThatOneCondition() {
    let f = ProgressBreakdown.assignees.filter("u2")
    #expect(f.conditions == [FilterCondition(.assignee, .in, ["u2"])])
    #expect(f.groups.isEmpty && f.match == .all)
    #expect(ProgressBreakdown.labels.filter(nil).conditions == [FilterCondition(.label, .in, [nil])], "No label")
}

// MARK: 12. The graph keeps its history readable

@Test func graphAxisKeepsHistoryAThirdOfTheWidth() {
    let now = at("2026-12-08T12:00:00.000Z")
    let start = now.addingTimeInterval(-8 * 7 * 86_400)
    let week: TimeInterval = 7 * 86_400
    // A target a year out stays off the axis.
    let far = ProjectGraphAxis(start: start, now: now, target: now.addingTimeInterval(52 * week), prediction: nil)
    #expect(far.targetBeyond)
    #expect(far.historyShare(now: now) >= 0.31)
    // A near target is on the axis, just before its end.
    let near = ProjectGraphAxis(start: start, now: now, target: now.addingTimeInterval(4 * week), prediction: nil)
    #expect(!near.targetBeyond)
    #expect(near.end > now.addingTimeInterval(4 * week) && near.end < now.addingTimeInterval(5 * week))
    // Nothing ahead: the history fills the width, even when it is a day or a minute old.
    for age in [week, 86_400, 60, 0] {
        let young = ProjectGraphAxis(start: now.addingTimeInterval(-age), now: now, target: nil, prediction: nil)
        #expect(young.end > now && young.start <= now)
        if age >= 86_400 { #expect(young.historyShare(now: now) > 0.95) }
    }
    // A far prediction is clamped to the axis.
    let p = ProjectPrediction(velocity: 1, remaining: 40, weeks: 4, likely: now.addingTimeInterval(30 * week),
                              optimistic: now.addingTimeInterval(20 * week), pessimistic: now.addingTimeInterval(40 * week))
    let late = ProjectGraphAxis(start: start, now: now, target: nil, prediction: p)
    #expect(late.historyShare(now: now) >= 0.31)
    #expect(late.clamp(p.pessimistic) == late.end)
}

// MARK: 13. Unpinning restores the view's sharing

@MainActor
@Test func unpinningAProjectsPageViewRestoresItsSharing() throws {
    let ws = try fixture()
    func view(_ id: String, owner: String, pinned: Bool, shared: Bool) -> Row {
        ["id": .string(id), "name": .string(id), "kind": "projects", "owner_id": .string(owner), "pinned": .bool(pinned), "shared": .bool(shared), "filters": .object([:]), "display": .object([:])]
    }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Jonas Weber"]],
        "views": [view("tab", owner: "u1", pinned: true, shared: true), view("wide", owner: "u1", pinned: false, shared: true),
                  view("mine", owner: "u1", pinned: false, shared: false), view("theirs", owner: "u2", pinned: true, shared: true)],
    ], seq: 2)
    ws.meId = "u1"
    // Saved straight onto the page (shared as a tab): personal for its owner once unpinned.
    ws.setPinned("tab", false)
    #expect(ws.views["tab"]?.pinned == false)
    #expect(ws.views["tab"]?.shared == false)
    // Shared before it was pinned: stays shared.
    ws.setPinned("wide", true)
    ws.setPinned("wide", false)
    #expect(ws.views["wide"]?.shared == true)
    // Personal before it was pinned (the server then shared it): personal again.
    ws.setPinned("mine", true)
    ws.overwriteLocal(entity: SavedView.entity, id: "mine", ["shared": .bool(true)])   // the server forces tabs shared
    #expect(ws.views["mine"]?.shared == true)
    ws.setPinned("mine", false)
    #expect(ws.views["mine"]?.shared == false)
    #expect(ws.views["mine"]?.display.object?["sharedBeforePin"] == nil, "the note is removed")
    // Someone else's view: unpinned, sharing untouched (only the owner may change it).
    ws.setPinned("theirs", false)
    #expect(ws.views["theirs"]?.pinned == false)
    #expect(ws.views["theirs"]?.shared == true)
}

// MARK: 14. Status type filter options are types

@MainActor
@Test func statusTypeFilterOptionsAreTypes() throws {
    let ws = try fixture()
    let options = ws.statusTypeOptions(team: "t1")
    #expect(options.map(\.value) == ["triage", "started", "unstarted"])
    #expect(options.map(\.title) == ["Triage", "Started", "Unstarted"])
    #expect(options.first?.sample?.id == "s-tri")
    // Picking "Triage" matches the issue in triage.
    let f = ViewFilter(conditions: [FilterCondition(.statusType, .in, [options[0].value])])
    #expect(ws.issues.values.filter { f.matches($0, in: ws) }.map(\.id) == ["b"])
}

// MARK: 15. Membership with no membership data

@MainActor
@Test func emptyMembershipCountsAsMemberEverywhere() throws {
    let ws = try fixture()
    #expect(ws.teamMembers.isEmpty)
    #expect(ws.isMember("u1", of: "t1"), "older servers send no team members")
    #expect(ws.defaultTemplate(team: "t1")?.id == "tm")
    #expect(ws.newIssueStartState(team: "t1", inTriageView: false)?.id != "s-tri", "a member doesn't start in triage")
    // With membership data they still agree.
    let other = try fixture(members: [["id": "m1", "team_id": "t1", "user_id": "u2"]])
    #expect(!other.isMember("u1", of: "t1"))
    #expect(other.defaultTemplate(team: "t1")?.id == "tn")
}
