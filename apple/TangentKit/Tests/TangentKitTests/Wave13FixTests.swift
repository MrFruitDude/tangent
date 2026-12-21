import Foundation
import Testing
@testable import TangentKit

// Wave 13 client fixes (parity.md, "Wave 13"): Reviews tabs that drag (REV-03), exact date
// ranges (REV-40), saved display options and filters, the stale notice; the pull request
// view's keys, reactions and palette; agents in Assignee menus and bulk delegation; agent
// session states; a release pipeline's branch and repository.

private let utc: Calendar = {
    var c = Calendar(identifier: .gregorian)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()

private func day(_ s: String) -> Date { Dates.parse(s + "T12:00:00.000Z")! }

@MainActor
private func reviewsWorkspace() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    func pr(_ n: Int, created: String, merged: String? = nil) -> Row {
        var r: Row = ["id": .string("pr\(n)"), "user_id": "u1", "repo": "tangent-dev/tangent", "number": .number(Double(n)), "title": .string("PR \(n)"),
                      "state": merged == nil ? "open" : "merged", "requested": true, "created_at": .string(created), "updated_at": .string(created)]
        if let merged { r["merged_at"] = .string(merged) }
        return r
    }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Ada Admin"]],
        "review_settings": [["id": "rs1", "user_id": "u1", "enabled": true]],
        "pull_requests": [
            pr(1, created: "2026-11-30T23:00:00.000Z"),
            pr(2, created: "2026-12-01T00:00:00.000Z"),
            pr(3, created: "2026-12-05T23:59:00.000Z"),
            pr(4, created: "2026-12-06T00:00:00.000Z"),
            pr(5, created: "2026-12-02T10:00:00.000Z", merged: "2026-12-03T10:00:00.000Z"),
        ],
    ], seq: 1)
    return ws
}

// MARK: Reviews

/// REV-03: dropping a tab pill on another moves it there and saves `tab_order`.
@MainActor @Test func reviewTabsReorderByDragging() throws {
    #expect(ReviewSettings.reorder([.awaiting, .authored], moving: .authored, onto: .awaiting) == [.authored, .awaiting])
    #expect(ReviewSettings.reorder([.authored, .awaiting], moving: .authored, onto: .awaiting) == [.awaiting, .authored])
    #expect(ReviewSettings.reorder([.awaiting, .authored], moving: .awaiting, onto: .awaiting) == [.awaiting, .authored], "onto itself: no change")
    let ws = try reviewsWorkspace()
    ws.dropReviewTab(.authored, onto: .awaiting)  // failed before: no drop, only "Move to front/back" menu items
    #expect(ws.reviewSettings.tabOrder == [.authored, .awaiting])
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.entity == "review_settings" && sent.data["tab_order"] == ["authored", "awaiting"])
    let before = ws.store.outboxCount()
    ws.dropReviewTab(.authored, onto: .authored)
    #expect(ws.store.outboxCount() == before, "nothing to save")
}

/// REV-40: the Filter menu's exact range covers whole days, both ends included, and swaps a
/// backwards range; merged ranges show merged pull requests.
@MainActor @Test func reviewDateRangesAreExactAndInclusive() throws {
    let ws = try reviewsWorkspace()
    let f = try #require(ReviewDateFilter.range(.opened, from: day("2026-12-01"), to: day("2026-12-05"), calendar: utc))
    #expect(f.from == Dates.parse("2026-12-01T00:00:00.000Z"))
    #expect(f.to.map { $0 >= Dates.parse("2026-12-05T23:59:59.000Z")! && $0 < Dates.parse("2026-12-06T00:00:00.000Z")! } == true)
    #expect(ReviewDateFilter.range(.opened, from: day("2026-12-05"), to: day("2026-12-01"), calendar: utc) == f, "backwards swaps")
    #expect(ReviewDateFilter.range(.opened, from: nil, to: nil, calendar: utc) == nil)
    var q = ReviewQuery().settingDateRange(.opened, from: day("2026-12-01"), to: day("2026-12-05"), calendar: utc)
    q.sort = .created
    #expect(ws.reviewItems(q).map(\.number) == [3, 2])  // 1 is the day before, 4 the day after, 5 merged (hidden)
    // Only an end: everything up to it.
    let upTo = ReviewQuery().settingDateRange(.opened, from: nil, to: day("2026-12-01"), calendar: utc)
    #expect(Set(ws.reviewItems(upTo).map(\.number)) == [1, 2])
    // A merged range turns on merged and closed.
    let merged = ReviewQuery().settingDateRange(.merged, from: day("2026-12-03"), to: day("2026-12-03"), calendar: utc)
    #expect(merged.showClosed)
    #expect(ws.reviewItems(merged).map(\.number) == [5])
    // Setting it again replaces it; clearing removes it.
    #expect(q.settingDateRange(.opened, from: day("2026-12-06"), to: nil, calendar: utc).dates.count == 1)
    #expect(q.settingDateRange(.opened, from: nil, to: nil, calendar: utc).dates.isEmpty)
    // A preset counts back from now each time.
    let preset = ReviewQuery().settingDatePreset(.opened, days: 7)
    #expect(Set(ws.reviewItems(preset, now: Dates.parse("2026-12-09T00:00:00.000Z")!).map(\.number)) == [3, 4])
    #expect(preset.dates.first?.summary { _ in "" } == "in the last 7 days")
}

/// Display options and filters are mine, synced in `view_preferences` (key `reviews`), and
/// come back on launch; the search text doesn't.
@MainActor @Test func reviewDisplayAndFiltersAreSavedAndRestored() throws {
    let ws = try reviewsWorkspace()
    #expect(ws.reviewDisplay == nil, "nothing saved yet")
    var q = ReviewQuery()
    q.tab = .authored; q.grouping = .repository; q.subgrouping = .author; q.sort = .size
    q.showDrafts = false; q.showClosed = true; q.showPreview = true; q.showLabels = false
    q.authors = ["maya"]; q.statuses = [.approved, .draft]; q.failingChecksOnly = true; q.labels = ["perf"]
    q.text = "resume"
    q = q.settingDateRange(.updated, from: day("2026-12-01"), to: day("2026-12-05"), calendar: utc).settingDatePreset(.opened, days: 30)
    ws.setReviewDisplay(q)  // failed before: nothing kept the Reviews display
    let saved = try #require(ws.reviewDisplay)
    #expect(saved == q.remembered)
    #expect(saved.text.isEmpty, "search is not kept")
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.entity == "view_preferences" && sent.kind == "create" && sent.data["view_key"] == "reviews" && sent.data["user_id"] == "u1")
    // The same again sends nothing; a change updates the row.
    let n = ws.store.outboxCount()
    ws.setReviewDisplay(q)
    #expect(ws.store.outboxCount() == n)
    q.showSnoozed = true
    ws.setReviewDisplay(q)
    #expect(ws.store.outbox().last?.kind == "update")
    // Another device's row restores (unknown keys and a bad date entry are ignored).
    let other = Workspace(store: try LocalStore.inMemory())
    other.meId = "u1"
    other.replaceAll(entities: [
        "users": [["id": "u1", "name": "Ada Admin"]],
        "view_preferences": [
            ["id": "vp1", "user_id": "u1", "view_key": "reviews", "display": [
                "reviewGrouping": "author", "showClosed": true, "authors": ["bo"], "futureOption": 3,
                "dates": [["field": "merged", "withinDays": 7], ["field": "nope"]],
            ]],
            ["id": "vp2", "user_id": "u2", "view_key": "reviews", "display": ["reviewGrouping": "size"]],
        ],
    ], seq: 1)
    let restored = try #require(other.reviewDisplay)
    #expect(restored.grouping == .author && restored.showClosed && restored.authors == ["bo"])
    #expect(restored.dates == [ReviewDateFilter(.merged, withinDays: 7)])
    #expect(restored.sort == ReviewQuery().sort, "missing keys keep the defaults")
}

/// "owner/repo#12 isn't in your reviews" goes once search, filters or the tab change, not
/// when only a display option does.
@Test func reviewNoticeClearsWhenSearchOrFiltersChange() {
    let base = ReviewQuery()
    var search = base; search.text = "sync"
    var filter = base; filter.authors = ["maya"]
    var tab = base; tab.tab = .authored
    let dated = base.settingDatePreset(.updated, days: 7)
    var display = base; display.grouping = .size; display.showPreview = true
    #expect(search.clearsNotice(from: base))  // failed before: the notice stayed until another lookup
    #expect(filter.clearsNotice(from: base))
    #expect(tab.clearsNotice(from: base))
    #expect(dated.clearsNotice(from: base))
    #expect(!display.clearsNotice(from: base))
    #expect(!base.clearsNotice(from: base))
}

// MARK: Pull request view

/// While the pull request covers the page, the hidden list's and issue's shortcuts do nothing;
/// Esc, the app-wide ⌘ keys, typing and the system's own keys still work.
@Test func prOverlayKeepsKeysFromTheHiddenPage() {
    func r(_ key: String, _ code: UInt16 = 0, cmd: Bool = false, shift: Bool = false, opt: Bool = false, ctrl: Bool = false, typing: Bool = false) -> PROverlayKeys.Route {
        PROverlayKeys.route(key: key, keyCode: code, command: cmd, shift: shift, option: opt, control: ctrl, typing: typing)
    }
    // List and issue shortcuts: dropped.
    for k in ["a", "s", "p", "l", "e", "i", "x", "j", "k", "c", "g", "1", "h"] { #expect(r(k) == .swallow, "\(k)") }  // failed before: no route; `a` opened Assignee for the hidden selection
    #expect(r("p", shift: true) == .swallow)
    #expect(r("", 36) == .swallow, "Return would open the hidden row")
    #expect(r("", 51) == .swallow, "Delete would trash the hidden selection")
    // ⌘ keys that act on the page go to the system (menus) instead of the app's handler.
    for k in ["a", "b", ".", "p", "i", "z", "k"] { #expect(r(k, cmd: true) == .passToSystem, "⌘\(k)") }
    #expect(r("p", cmd: true, shift: true) == .passToSystem)
    #expect(r("c", cmd: true, opt: true) == .passToSystem)
    #expect(r("r", ctrl: true) == .passToSystem)
    // Still handled: Esc (closes the overlay), tabs, back and forward, the agent chat, help.
    #expect(r("", 53) == .handle)
    for k in ["t", "w", "[", "]", "1", "j", "/"] { #expect(r(k, cmd: true) == .handle, "⌘\(k)") }
    #expect(r("?", shift: true) == .handle)
    // Scrolling keys go to the view's scroll view.
    for code: UInt16 in [125, 126, 49, 121, 116] { #expect(r("", code) == .passToSystem) }
    // Typing in the view's own fields: handled as usual, except the palette.
    #expect(r("a", typing: true) == .handle)
    #expect(r("k", cmd: true, typing: true) == .passToSystem)
}

/// Reaction chips toggle: a tap on one of mine removes it (`DELETE …/reactions`).
@Test func prReactionChipsToggle() throws {
    #expect(PRReactionToggle.action("+1", mine: []) == .add)
    #expect(PRReactionToggle.action("+1", mine: ["+1", "heart"]) == .remove)  // failed before: every tap posted another reaction
    #expect(PRReactionToggle.remember(.add, "eyes", in: ["+1"]) == ["+1", "eyes"])
    #expect(PRReactionToggle.remember(.remove, "+1", in: ["+1"]) == [])
    // What the server says wins over what this window remembers.
    #expect(PRReactionToggle.mine(server: ["heart"], remembered: ["+1"]) == ["heart"])
    #expect(PRReactionToggle.mine(server: nil, remembered: ["+1"]) == ["+1"])
    // `my_reactions` decodes when sent (names or emoji), and is nil when not.
    let json = """
    {"kind": "comment", "id": 301, "author": {"login": "kim"}, "body": "Looks good", "reactions": {"+1": 2, "rocket": 1}, "my_reactions": ["+1", "🚀"]}
    """
    let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
    let c = try d.decode(PRComment.self, from: Data(json.utf8))
    #expect(c.myReactions == ["+1", "rocket"])
    let bare = try d.decode(PRComment.self, from: Data(#"{"kind": "comment", "id": 1, "author": {"login": "kim"}}"#.utf8))
    #expect(bare.myReactions == nil)
}

/// People and agents come from Tangent's palette, the same colour for the same login.
@Test func peopleColoursComeFromTangentsPalette() {
    #expect(TangentPalette.person("lee") == TangentPalette.person("LEE"))
    for login in ["lee", "kim", "maya", "bo", "octocat", "dependabot[bot]"] {
        #expect(TangentPalette.monogram.contains(TangentPalette.person(login)))
    }
    #expect(!TangentPalette.accents.contains("#5E6AD2"))
}

// MARK: Agents in Assignee menus

@MainActor
private func agentsWorkspace() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [
            ["id": "u1", "name": "Ada Admin"],
            ["id": "u2", "name": "Maya Chen"],
            ["id": "claude", "name": "Claude", "kind": "system", "agent": ["assignable": true]],
            ["id": "codex", "name": "Codex", "kind": "system", "agent": ["assignable": true, "teams": ["t1"]]],
            ["id": "quiet", "name": "Mention-only", "kind": "system", "agent": ["assignable": false]],
            ["id": "gone", "name": "Removed", "kind": "system", "active": false, "agent": ["assignable": true]],
            ["id": "bot", "name": "Tangent", "kind": "system"],
        ],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"], ["id": "t2", "key": "WEB", "name": "Web"]],
        "workflow_states": [["id": "s", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 0]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "One", "state_id": "s", "assignee_id": "u2", "sort_order": 1],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Two", "state_id": "s", "sort_order": 2],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Three", "state_id": "s", "assignee_id": "u1", "sort_order": 3],
            ["id": "i4", "team_id": "t2", "number": 4, "title": "Four", "state_id": "s", "sort_order": 4],
        ],
    ], seq: 1)
    return ws
}

/// The Assignee menus (issue, `a`, composer) list assignable agents after people; picking one
/// delegates the issue and keeps its assignee; the selection bar delegates several at once.
@MainActor @Test func agentsShowInAssigneeMenusAndPickingOneDelegates() throws {
    let ws = try agentsWorkspace()
    #expect(!ws.sortedUsers.contains { $0.isAgent }, "people lists stay people")
    #expect(ws.assignableAgents(issues: ["i1"]).map(\.id) == ["claude", "codex"])  // failed before: no agent list for Assignee menus
    #expect(ws.assignableAgents(issues: ["i1", "i4"]).map(\.id) == ["claude"], "Codex can't work in Web")
    #expect(ws.assignableAgents(teams: ["t2"]).map(\.id) == ["claude"])
    #expect(ws.assignableAgents(issues: []).isEmpty)
    #expect(AssigneePick.resolve("claude", users: ws.users) == .delegate("claude"))
    #expect(AssigneePick.resolve("u2", users: ws.users) == .assign("u2"))
    #expect(AssigneePick.resolve(nil, users: ws.users) == .assign(nil))
    // One issue: the agent is delegated, Maya stays assignee.
    #expect(ws.pickAssignee(["i1"], "codex") == .delegate("codex"))
    #expect(ws.issues["i1"]?.delegateId == "codex" && ws.issues["i1"]?.assigneeId == "u2")
    // A person still assigns.
    ws.pickAssignee(["i1"], "u1")
    #expect(ws.issues["i1"]?.assigneeId == "u1" && ws.issues["i1"]?.delegateId == "codex")
    // Bulk: three issues delegated in one pick, each keeping its assignee.
    ws.pickAssignee(["i1", "i2", "i3"], "claude")
    #expect(["i1", "i2", "i3"].map { ws.issues[$0]?.delegateId } == ["claude", "claude", "claude"])
    #expect(["i1", "i2", "i3"].map { ws.issues[$0]?.assigneeId } == ["u1", nil, "u1"])
    let sent = ws.store.outbox().filter { $0.data["delegate_id"] == "claude" }
    #expect(Set(sent.map { $0.id }) == ["i1", "i2", "i3"])
    // No delegate, for all of them.
    ws.setDelegate(["i1", "i2", "i3"], to: nil)
    #expect(["i1", "i2", "i3"].allSatisfy { ws.issues[$0]?.delegateId == nil })
}

// MARK: Agent session states

/// An ended session shows its last error's text, not a generic "Failed" or "Stopped
/// responding"; "Not responding" while the agent hasn't answered; working again once revived.
@Test func endedSessionsShowTheirErrorText() {
    func session(_ status: String) -> AgentSession {
        var r: Row = ["id": "s1", "app_user_id": "agent", "status": .string(status), "created_at": "2026-12-09T10:00:00.000Z"]
        // `stale` here is the ended kind (the agent can no longer work on the issue).
        if status == "stale" { r["ended_at"] = "2026-12-09T10:30:00.000Z" }
        return AgentSession(row: r)!
    }
    func act(_ id: String, _ type: String, _ body: String, ephemeral: Bool = false, at: String) -> AgentActivity {
        AgentActivity(row: ["id": .string(id), "session_id": "s1", "type": .string(type), "body": .string(body), "ephemeral": .bool(ephemeral), "created_at": .string(at)])!
    }
    let failed = [act("a1", "thought", "Reading", at: "2026-12-09T10:00:01.000Z"),
                  act("a2", "error", "Couldn't clone tangent-dev/tangent: permission denied\nstack…", at: "2026-12-09T10:00:05.000Z")]
    #expect(AgentSessionRules.statusText(session("error"), failed) == "Couldn't clone tangent-dev/tangent: permission denied")  // failed before: always "Failed"
    #expect(AgentSessionRules.statusText(session("stale"), failed) == "Couldn't clone tangent-dev/tangent: permission denied")
    // An error long ago, then a response: the generic text.
    let answered = failed + [act("a3", "response", "Done after retrying", at: "2026-12-09T10:01:00.000Z")]
    #expect(AgentSessionRules.statusText(session("stale"), answered) == "Ended")
    // A trailing ephemeral thought doesn't hide the error.
    #expect(AgentSessionRules.statusText(session("error"), failed + [act("a4", "thought", "…", ephemeral: true, at: "2026-12-09T10:02:00.000Z")]).hasPrefix("Couldn't clone"))
    #expect(AgentSessionRules.statusText(session("error"), []) == "Failed")
    #expect(AgentSessionRules.statusText(session("complete"), failed) == "Done")
    let long = String(repeating: "x", count: 300)
    #expect(AgentSessionRules.statusText(session("error"), [act("a5", "error", long, at: "2026-12-09T10:00:05.000Z")]).count == 120)
    #expect(AgentSessionRules.statusText(session("unresponsive"), []) == "Not responding")
    #expect(AgentSessionRules.statusText(session("active"), failed) == "Working", "revived")
}

// MARK: Release pipelines

/// A pipeline's Branch and Repository (`owner/name`) fields: trimmed, empty clears, a bad
/// repository is refused before sending.
@MainActor @Test func pipelineBranchAndRepositoryAreSaved() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Ada Admin", "role": "admin"]],
        "release_pipelines": [["id": "p1", "name": "iOS", "type": "continuous", "created_at": "2026-12-01T00:00:00.000Z", "branch": "main"]],
    ], seq: 1)
    #expect(ws.releasePipelines["p1"]?.branch == "main" && ws.releasePipelines["p1"]?.repository == nil)
    #expect(ws.setPipelineSource("p1", branch: " release/1.4 ", repository: "tangent-dev/tangent") == nil)  // failed before: no Branch/Repository on the Mac
    var sent = try #require(ws.store.outbox().last)
    #expect(sent.entity == "release_pipelines" && sent.id == "p1" && sent.kind == "update")
    #expect(sent.data == ["branch": "release/1.4", "repository": "tangent-dev/tangent"])
    #expect(ws.releasePipelines["p1"]?.branch == "release/1.4" && ws.releasePipelines["p1"]?.repository == "tangent-dev/tangent")
    // Clearing the repository sends null; an unchanged branch isn't sent.
    #expect(ws.setPipelineSource("p1", branch: "release/1.4", repository: "  ") == nil)
    sent = try #require(ws.store.outbox().last)
    #expect(sent.data == ["repository": .null])
    #expect(ws.releasePipelines["p1"]?.repository == nil)
    // Refused before sending.
    let n = ws.store.outboxCount()
    #expect(ws.setPipelineSource("p1", repository: "tangent") == .repository)
    #expect(ws.setPipelineSource("p1", repository: "a/b/c") == .repository)
    #expect(ws.setPipelineSource("p1", branch: "my branch") == .branch)
    #expect(ws.store.outboxCount() == n)
    #expect(PipelineSourceError.repository.message.contains("owner/name"))
}

/// The GitHub link lives in Settings › Account › Connected accounts; the copy says so.
@Test func githubLinkCopyPointsToConnectedAccounts() {
    for text in [GitHubLinkCopy.reviewAsYourself, GitHubLinkCopy.turnOnReviews, GitHubLinkCopy.first] {
        #expect(text.contains("Settings › Account › Connected accounts"))  // failed before: the views said Settings › Preferences
        #expect(!text.contains("Preferences"))
    }
}
