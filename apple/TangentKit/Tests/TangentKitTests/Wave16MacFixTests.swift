import Foundation
import Testing
@testable import TangentKit

// Wave 16's Mac defects: the sync indicator, initiative tabs on the
// Projects page and their editor, drag-nesting, guests on Initiatives, the automations panel and
// palette, and the desktop tabs.

private typealias Tabs = DesktopTabs<String>

/// One project, one initiative with two tabs, one pinned and one unpinned Projects-page view.
@MainActor
private func viewsFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let none: JSON = ["match": "all", "conditions": []]
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"]],
        "projects": [["id": "p1", "name": "Sync", "status": "started", "team_ids": ["t1"]]],
        "initiatives": [["id": "co", "name": "Company", "status": "active", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"]],
        "views": [
            ["id": "pv-active", "name": "Active", "kind": "projects", "pinned": true, "shared": true, "owner_id": "u1", "sort_order": 1, "filters": none, "display": [:]],
            ["id": "pv-draft", "name": "Unpinned", "kind": "projects", "shared": false, "owner_id": "u1", "filters": none, "display": [:]],
            ["id": "it-a", "name": "In progress", "kind": "projects", "initiative_id": "co", "shared": true, "owner_id": "u1", "sort_order": 1, "filters": none, "display": [:]],
            ["id": "it-b", "name": "At risk", "kind": "projects", "initiative_id": "co", "shared": true, "owner_id": "u1", "sort_order": 2, "filters": none, "display": [:]],
        ],
    ], seq: 1)
    return ws
}

// 2. Initiative tabs belong to their initiative, not to the Projects page or the Views list.
@MainActor
@Test func initiativeTabsStayOffTheProjectsPage() throws {
    let ws = try viewsFixture()
    #expect(ws.projectListViews.map(\.id) == ["pv-active", "pv-draft"])
    #expect(!ws.projectListViews.filter { !$0.pinned }.contains { $0.initiativeId != nil }, "Add saved view to Projects page offers no initiative tab")
    #expect(Set(ws.viewDirectory(team: nil).map(\.id)) == ["pv-active", "pv-draft"], "the Views list shows them on their initiative only")
}

// 3. INIT-14: initiative tabs reorder among themselves.
@MainActor
@Test func initiativeTabsReorder() throws {
    let ws = try viewsFixture()
    #expect(ws.initiativeTabs("co").map(\.id) == ["it-a", "it-b"])
    ws.moveTab("it-b", before: "it-a")
    #expect(ws.initiativeTabs("co").map(\.id) == ["it-b", "it-a"])
}

// 6. The palette offers a run on the selection only within the server's 50-issue limit.
@MainActor
@Test func runOnSelectionStopsAtTheServersLimit() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let issues: [Row] = (1...51).map { n in ["id": .string("i\(n)"), "team_id": "eng", "title": "Issue", "number": .number(Double(n)), "state_id": "s1"] }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering"]],
        "team_members": [["id": "m1", "team_id": "eng", "user_id": "u1", "role": "member"]],
        "issues": issues,
        "automations": [["id": "label", "name": "Label helper", "team_id": "eng", "enabled": true, "draft": false,
                         "trigger": ["type": "event", "entity": "issues", "event": "updated"], "instructions": "x"]],
    ], seq: 1)
    let ids = (1...51).map { "i\($0)" }
    #expect(AutomationAuthoringRules.runnableOnSelection(ws, issueIds: Array(ids.prefix(50)), permissions: nil).map(\.id) == ["label"])
    #expect(AutomationAuthoringRules.runnableOnSelection(ws, issueIds: ids, permissions: nil).isEmpty, "51 issues: past the limit")
}

// 7. Close Other Tabs and Close Tabs to the Right keep pinned tabs, as browsers do.
@Test func closingInBatchesKeepsPinnedTabs() {
    var t = Tabs(start: "a")
    _ = t.open("b", current: "a")
    _ = t.open("c", current: "b")
    _ = t.open("d", current: "c")
    t.setPinned(0, true, current: "d")                      // a pinned
    _ = t.closeOthers(2, current: "d")                      // keep c (and pinned a)
    #expect(t.tabs.map(\.location) == ["a", "c"])
    #expect(t.tabs.first?.pinned == true)
    var r = Tabs(start: "a")
    _ = r.open("b", current: "a")
    _ = r.open("c", current: "b")
    r.setPinned(2, true, current: "c")                      // c pinned: now first
    _ = r.closeToRight(0, current: "c")                     // right of c: a, b
    #expect(r.tabs.map(\.location) == ["c"])
    _ = r.open("x", current: "c")
    r.setPinned(1, true, current: "x")                      // pinned c, x
    _ = r.open("y", current: "x")
    _ = r.closeToRight(0, current: "y")                     // x is pinned and stays; y closes
    #expect(r.tabs.map(\.location) == ["c", "x"])
}

// 7. A reopened tab that comes back unpinned goes after the pinned ones.
@Test func reopenedTabsKeepPinnedTabsFirst() {
    var t = Tabs(start: "a")
    _ = t.open("b", current: "a")
    t.setPinned(0, true, current: "b")                      // pinned a, then b
    _ = t.close([0], current: "b")                          // a closes
    _ = t.open("a", current: "b")
    t.setPinned(1, true, current: "a")                      // a is pinned again elsewhere
    _ = t.reopenClosed(current: "a")                        // the old a returns unpinned
    let pinnedFirst = t.tabs.prefix { $0.pinned }.count == t.tabs.filter(\.pinned).count
    #expect(pinnedFirst, "pinned tabs come first: \(t.tabs.map { "\($0.location)\($0.pinned ? "*" : "")" })")
}

// MARK: - New rules (these did not compile before the fix)

// 1. MOB-09: the backlog clock runs on its own timer; the Inbox watch also uses it.
@Test func theSyncClockShowsSyncingTwoSecondsAfterChangesQueue() {
    var clock = SyncBacklogClock()
    let t0 = Date(timeIntervalSince1970: 1_000)
    #expect(clock.tick(pending: 1, now: t0) == nil)
    #expect(clock.tick(pending: 1, now: t0.addingTimeInterval(1.9)) == nil)
    #expect(clock.tick(pending: 2, now: t0.addingTimeInterval(2.1)) == "Syncing 2", "the wait counts from the first queued change")
    #expect(clock.tick(pending: 0, now: t0.addingTimeInterval(3)) == nil)
    #expect(clock.tick(pending: 1, now: t0.addingTimeInterval(4)) == nil, "a new backlog starts its own wait")
    #expect(clock.tick(pending: 12, now: t0.addingTimeInterval(4.1)) == "Syncing 12")
}

@Test func syncInboxOnlyWarnsForProblemsAndClearsOnRecovery() {
    var state = SyncInboxState()
    let now = Date()
    #expect(state.update(account: "a", status: .connecting, pending: 0, now: now) == nil)
    #expect(state.update(account: "a", status: .live, pending: 0, now: now) == nil)
    #expect(state.update(account: "a", status: .failed("timeout"), pending: 1, now: now) == .unavailable)
    #expect(state.update(account: "a", status: .connecting, pending: 1, now: now) == .unavailable)
    #expect(state.update(account: "a", status: .live, pending: 0, now: now) == nil)
    #expect(state.update(account: "a", status: .failed(SyncEngine.invalidTokenMessage), pending: 0, now: now) == .signIn)
    #expect(state.update(account: "b", status: .connecting, pending: 0, now: now) == nil)
    #expect(state.update(account: "b", status: .offline, pending: 2, now: now) == .unavailable)
    #expect(state.update(account: nil, status: .offline, pending: 2, now: now) == nil)
}

@Test func syncInboxOnlyWarnsForAStalledUpload() {
    var state = SyncInboxState()
    let now = Date()
    #expect(state.update(account: "a", status: .live, pending: 10, now: now) == nil)
    #expect(state.update(account: "a", status: .live, pending: 10, now: now.addingTimeInterval(15)) == .stalled)
    #expect(state.update(account: "a", status: .live, pending: 2, now: now.addingTimeInterval(16)) == nil)
    #expect(state.update(account: "a", status: .live, pending: 0, now: now.addingTimeInterval(32)) == nil)
}

// 3. INIT-14: a tab's filters, name and place change; tabs move left and right.
@MainActor
@Test func initiativeTabsAreEditable() throws {
    let ws = try viewsFixture()
    ws.setInitiativeTabFilter("it-a", ProjectFilter(conditions: [ProjectCondition(.health, .in, ["at_risk"])]))
    let tab = try #require(ws.views["it-a"])
    let f = try #require(ViewJSON.decode(ProjectFilter.self, tab.filtersJSON))
    #expect(f.values(.health) == ["at_risk"])
    ws.renameInitiativeTab("it-a", "  Watch list ")
    #expect(ws.views["it-a"]?.name == "Watch list")
    ws.renameInitiativeTab("it-a", "   ")
    #expect(ws.views["it-a"]?.name == "Watch list", "a blank name is ignored")
    ws.moveInitiativeTab("it-a", by: 1)
    #expect(ws.initiativeTabs("co").map(\.id) == ["it-b", "it-a"])
    ws.moveInitiativeTab("it-a", by: -1)
    #expect(ws.initiativeTabs("co").map(\.id) == ["it-a", "it-b"])
    #expect(ws.canMoveInitiativeTab("it-a", by: -1) == false && ws.canMoveInitiativeTab("it-a", by: 1))
}

// 4. INIT-21: one drop function nests, moves and un-nests.
@MainActor
@Test func droppingInitiativesNestsMovesAndUnnests() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
        "initiatives": [
            ["id": "co", "name": "Company", "status": "active", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "apps", "name": "Apps", "status": "active", "parent_id": "co", "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "solo", "name": "Solo", "status": "active", "sort_order": 3, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "initiative_parents": [["id": "e1", "initiative_id": "apps", "parent_id": "co", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"]],
    ], seq: 1)
    #expect(InitiativeDrag.parse(InitiativeDrag.payload("apps", from: "co"))?.from == "co")
    #expect(InitiativeDrag.parse("plain text") == nil)
    // Dragged from under Company onto Solo: it moves.
    #expect(ws.dropInitiatives([InitiativeDrag.payload("apps", from: "co")], onto: "solo"))
    #expect(ws.parentIds(of: "apps") == ["solo"])
    // Out onto the top level: it leaves the parent it was dragged from.
    #expect(ws.dropInitiatives([InitiativeDrag.payload("apps", from: "solo")], onto: nil))
    #expect(ws.parentIds(of: "apps").isEmpty)
    // A top-level row dropped on the top level, or onto itself, does nothing.
    #expect(!ws.dropInitiatives([InitiativeDrag.payload("apps", from: nil)], onto: nil))
    #expect(!ws.dropInitiatives([InitiativeDrag.payload("apps", from: nil)], onto: "apps"))
    // T: the overview without the tree lists every initiative at the top.
    var o = ws.initiativeTreeOptions; o.flat = true; ws.setInitiativeTreeOptions(o)
    _ = ws.dropInitiatives([InitiativeDrag.payload("apps", from: nil)], onto: "co")
    #expect(ws.initiativeTree(in: .active).allSatisfy { $0.depth == 0 && !$0.hasChildren })
    #expect(ws.initiativeTree(in: .active).count == 3)
}

// 5. Guests never see initiative actions, even before the workspace switch has loaded.
@Test func guestsSeeNoInitiativeActions() throws {
    let guest = try #require(User(row: ["id": "g", "name": "Guest", "role": "guest"]))
    let member = try #require(User(row: ["id": "m", "name": "Member", "role": "member"]))
    #expect(!InitiativeAccess.showsActions(me: guest, enabled: true, loaded: true))
    #expect(!InitiativeAccess.showsActions(me: guest, enabled: false, loaded: false))
    #expect(!InitiativeAccess.showsActions(me: nil, enabled: true, loaded: false), "unknown person: nothing yet")
    #expect(InitiativeAccess.showsActions(me: member, enabled: false, loaded: false))
    #expect(!InitiativeAccess.showsActions(me: member, enabled: false, loaded: true))
    #expect(!InitiativeAccess.opens(me: guest) && InitiativeAccess.opens(me: member) && InitiativeAccess.opens(me: nil))
}

// 6. Only the latest version is current; a move is announced once the server takes it.
@Test func onlyTheLatestVersionIsCurrent() throws {
    let trigger: JSON = ["type": "event", "entity": "issues", "event": "updated"]
    let same: [JSON] = [1, 2, 3].map { ["number": .number(Double($0)), "name": "Digest", "description": "", "instructions": "x", "trigger": trigger] }
    let versions = same.compactMap(AutomationVersion.init)
    #expect(AutomationVersion.current(in: versions) == 3)
    #expect(AutomationVersion.current(in: []) == nil)
}

@Test func aMoveIsAnnouncedOnlyWhenAccepted() {
    #expect(AutomationAuthoringRules.moveOutcome(pending: false, error: nil, place: "Operations") == .moved("Moved to Operations."))
    #expect(AutomationAuthoringRules.moveOutcome(pending: false, error: "you can't manage automations in that team", place: "Operations")
            == .refused("Couldn't move to Operations: you can't manage automations in that team"))
    #expect(AutomationAuthoringRules.moveOutcome(pending: true, error: nil, place: "Operations") == .waiting("Moving to Operations once the server is reachable."))
    #expect(AutomationAuthoringRules.maxSelection == 50)
}

// 7. ⌘Z compares when edits happened, not how deep the stack is.
@MainActor
@Test func undoFollowsTheLastUndoableEditPastTheStackLimit() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    for n in 0..<55 { ws.pushUndo("Undo \(n)", [Mutation(entity: "issues", id: "i\(n)", kind: "update", data: ["priority": 1])]) }
    #expect(ws.undoStack.count == 50)
    var t = Tabs(start: "a")
    _ = t.open("b", current: "a")
    _ = t.close([1], current: "b", undoMark: ws.undoMark)
    #expect(t.undoReopensTabs(lastEdit: ws.lastUndoableEdit), "the close came last")
    ws.pushUndo("Undo edit", [Mutation(entity: "issues", id: "x", kind: "update", data: ["priority": 2])])
    #expect(ws.undoStack.count == 50)
    #expect(!t.undoReopensTabs(lastEdit: ws.lastUndoableEdit), "the edit came after the close")
    _ = ws.undo()
    #expect(t.undoReopensTabs(lastEdit: ws.lastUndoableEdit), "with the edit undone, the tabs are next")
    #expect(!Tabs(start: "z").undoReopensTabs(lastEdit: nil))
}

// 7. ⇧⌘T leaves text fields alone and passes the key on when nothing can be reopened.
@Test func reopenTabsKeyRespectsTyping() {
    #expect(TabKeys.reopenHandles(typing: false, canReopen: true))
    #expect(!TabKeys.reopenHandles(typing: true, canReopen: true))
    #expect(!TabKeys.reopenHandles(typing: false, canReopen: false))
}

// 7. The other-server notice names ports when only the port differs.
@Test func otherServerNoticeShowsThePort() throws {
    let server = try #require(URL(string: "http://127.0.0.1:7945"))
    #expect(PageLink.otherServerNotice(host: "127.0.0.1:7946", server: server)
            == "This link is for 127.0.0.1:7946. Tangent is connected to 127.0.0.1:7945.")
    #expect(PageLink.otherServerNotice(host: "127.0.0.1", server: server)
            == "This link is for 127.0.0.1:80. Tangent is connected to 127.0.0.1:7945.")
    let hosted = try #require(URL(string: "https://tracker.example"))
    #expect(PageLink.otherServerNotice(host: "other.example", server: hosted)
            == "This link is for other.example. Tangent is connected to tracker.example.")
}

// Settings › Integrations › Rotate secret: the server changes the secret in place
// (`PUT /api/inbound-tokens/<id>/signing-secret`), so the address and its URL stay.
@Test func rotatingAnAdapterSecretKeepsTheAddress() async throws {
    let host = "rotate.test"
    let c = ServerConfig(url: URL(string: "http://\(host)")!, token: "t")
    let answer = #"{"id": "o1", "signed": true, "signing_secret": "another-secret-1234"}"#
    var session = StubServer.session(host: host, [.init(status: 200, body: answer)])
    let rotated = try await InboundAPI.rotateSecret(c, id: "o1", secret: "another-secret-1234", session: session)
    #expect(rotated.id == "o1" && rotated.signingSecret == "another-secret-1234")
    #expect(StubServer.requests(host) == [.init(method: "PUT", path: "/api/inbound-tokens/o1/signing-secret", body: ["signing_secret": "another-secret-1234"])])
    // No secret typed: the server makes one.
    session = StubServer.session(host: host, [.init(status: 200, body: #"{"id": "o1", "signed": true, "signing_secret": "server-made-secret"}"#)])
    #expect(try await InboundAPI.rotateSecret(c, id: "o1", secret: nil, session: session).signingSecret == "server-made-secret")
    #expect(StubServer.requests(host) == [.init(method: "PUT", path: "/api/inbound-tokens/o1/signing-secret", body: [:])])
}
