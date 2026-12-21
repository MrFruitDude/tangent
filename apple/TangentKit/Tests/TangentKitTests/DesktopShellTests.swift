import Foundation
import Testing
@testable import TangentKit

// The desktop shell: tabs with their own history, pinned tabs,
// reopening closed tabs, page links behind tangent://, the pending-sync indicator and the
// automatic-update preference.

private typealias Tabs = DesktopTabs<String>

// MOB-25: back and forward stay inside a tab.
@Test func eachTabKeepsItsOwnBackAndForwardHistory() {
    var t = Tabs(start: "inbox")
    t.record("inbox")                       // go to "mine"
    t.record("mine")                        // go to "TNG"
    #expect(t.back == ["inbox", "mine"])
    // A new tab starts with no history of its own.
    var now = t.open("projects", current: "TNG")
    #expect(now == "projects" && t.activeTab == 1 && t.back.isEmpty && t.forward.isEmpty)
    t.record(now); now = "views"
    // Back in the second tab walks only its own places, then stops: it never moves to tab 1.
    #expect(t.goBack(from: now) == "projects")
    #expect(t.goBack(from: "projects") == nil)
    #expect(t.activeTab == 1)
    #expect(t.forward == ["views"])
    // Switching keeps each tab's place and history.
    #expect(t.select(0, current: "projects") == "TNG")
    #expect(t.back == ["inbox", "mine"] && t.forward.isEmpty)
    #expect(t.goBack(from: "TNG") == "mine")
    #expect(t.forward == ["TNG"])
    #expect(t.select(1, current: "mine") == "projects")
    #expect(t.forward == ["views"])
    #expect(t.goForward(from: "projects") == "views")
    // Moving somewhere new clears forward; history keeps at most `historyLimit` places.
    #expect(t.select(0, current: "views") == "mine")
    t.record("mine")
    #expect(t.forward.isEmpty)
    for i in 0..<150 { t.record("p\(i)") }
    #expect(t.back.count == Tabs.historyLimit && t.back.last == "p149")
}

// MOB-25: pinned tabs sit first, keep their place and aren't replaced by new content.
@Test func pinnedTabsStayFirstAndNewContentOpensBesideThem() {
    var t = Tabs(start: "inbox")
    _ = t.open("TNG", current: "inbox")
    _ = t.open("views", current: "TNG")
    // Pinning the third tab moves it to the front, with the active tab following it.
    t.setPinned(2, true, current: "views")
    #expect(t.tabs.map(\.location) == ["views", "inbox", "TNG"])
    #expect(t.tabs.map(\.pinned) == [true, false, false])
    #expect(t.activeTab == 0)
    // Navigating from a pinned tab opens a new tab right after the pinned ones; the pinned tab
    // keeps its page.
    #expect(t.activePinned)
    let fresh = t.leavePinned(current: "views")
    #expect(fresh == "views")
    #expect(t.tabs.map(\.location) == ["views", "views", "inbox", "TNG"])
    #expect(t.activeTab == 1 && !t.activePinned && t.back.isEmpty)
    // A second pinned tab goes after the first; unpinning puts a tab first among the rest.
    t.setPinned(3, true, current: "project-x")
    #expect(t.tabs.map(\.location) == ["views", "TNG", "project-x", "inbox"])
    #expect(t.activeTab == 2)
    t.setPinned(0, false, current: "project-x")
    #expect(t.tabs.map(\.pinned) == [true, false, false, false])
    #expect(t.tabs.map(\.location) == ["TNG", "views", "project-x", "inbox"])
    #expect(t.pinnedLocations == ["TNG"])
}

// MOB-25: pinned tabs come back after a restart, ahead of the tab the app opens on.
@Test func pinnedTabsAreRestoredAtLaunch() {
    var t = Tabs(start: "mine")
    t.restorePinned(["views", "project-a"])
    #expect(t.tabs.map(\.location) == ["views", "project-a", "mine"])
    #expect(t.tabs.map(\.pinned) == [true, true, false])
    // The app keeps showing the page it opened on.
    #expect(t.activeTab == 2)
    // Restoring again (another sign-in) never duplicates them.
    t.restorePinned(["views", "project-a"])
    #expect(t.tabs.count == 3)
    // A saved account's tabs that hold the same place are pinned instead of copied.
    var saved = Tabs(tabs: [DesktopTab(location: "mine"), DesktopTab(location: "views")], activeTab: 0)
    saved.restorePinned(["views"])
    #expect(saved.tabs.map(\.location) == ["views", "mine"] && saved.tabs.map(\.pinned) == [true, false] && saved.activeTab == 1)
    // Persisted form: one line per pinned tab.
    #expect(PinnedTabStore.decode(PinnedTabStore.encode(["a|b", "c"])) == ["a|b", "c"])
    #expect(PinnedTabStore.decode(nil) == [])
}

// MOB-26: closed tabs come back newest first, a batch closed together comes back together.
@Test func reopeningClosedTabsRestoresTheLatestBatch() {
    var t = Tabs(start: "a")
    _ = t.open("b", current: "a")
    _ = t.open("c", current: "b")
    _ = t.open("d", current: "c")
    t.record("d"); // history in tab d
    // Close tab b on its own.
    #expect(t.close([1], current: "e") == nil)          // the active tab stays
    #expect(t.tabs.map(\.location) == ["a", "c", "e"])
    // "Close other tabs" on c: a and e go together, as one batch.
    let now = t.closeOthers(1, current: "e")
    #expect(now == "c" && t.tabs.map(\.location) == ["c"] && t.activeTab == 0)
    #expect(t.closed.count == 2 && t.closed.last?.tabs.count == 2)
    // Undo: both come back where they were, the last active one selected, its history intact.
    #expect(t.reopenClosed(current: "c") == "e")
    #expect(t.tabs.map(\.location) == ["a", "c", "e"])
    #expect(t.activeTab == 2 && t.back == ["d"])
    // Undo again: b comes back at its old place.
    #expect(t.reopenClosed(current: "e") == "b")
    #expect(t.tabs.map(\.location) == ["a", "b", "c", "e"])
    #expect(t.reopenClosed(current: "b") == nil)
    // The last tab can't be closed; closing every tab keeps the active one.
    var one = Tabs(start: "x")
    #expect(one.close([0], current: "x") == nil && one.tabs.count == 1 && one.closed.isEmpty)
    _ = one.open("y", current: "x")
    _ = one.close([0, 1], current: "y")
    #expect(one.tabs.map(\.location) == ["y"] && one.closed.last?.tabs.map(\.tab.location) == ["x"])
    // Closing tabs to the right is one batch too.
    var r = Tabs(start: "1")
    _ = r.open("2", current: "1"); _ = r.open("3", current: "2"); _ = r.select(0, current: "3")
    _ = r.closeToRight(0, current: "1")
    #expect(r.tabs.map(\.location) == ["1"] && r.closed.last?.tabs.count == 2)
}

// MOB-26: ⌘Z reopens tabs only when closing them was the last thing undoable.
@Test func undoPicksTabsOrTheLastEditWhicheverCameLast() {
    var t = Tabs(start: "a")
    _ = t.open("b", current: "a")
    _ = t.close([1], current: "b", undoMark: 3)
    #expect(t.undoReopensTabs(lastEdit: 3))
    // An edit after the close (a newer undo mark) is undone first.
    #expect(!t.undoReopensTabs(lastEdit: 4))
    #expect(!Tabs(start: "z").undoReopensTabs(lastEdit: nil))
}

// MOB-03: tangent:// in front of a page address opens that page.
@Test func tangentInFrontOfAPageAddressBecomesAnAppLink() {
    func app(_ s: String) -> String? { PageLink.appLink(URL(string: s)!)?.absoluteString }
    #expect(app("tangent://tangent.example.com/issue/TNG-12") == "tangent://issue/TNG-12")
    #expect(app("tangent://127.0.0.1:7948/project/p-1/issues?filter=%7B%7D") == "tangent://project/p-1/issues?filter=%7B%7D")
    #expect(app("tangent://tracker.local/document/d-9#setup") == "tangent://document/d-9#setup")
    #expect(app("tangent://tracker.local/team/TNG/active") == "tangent://team/TNG/active")
    #expect(app("tangent://tracker.local/new?title=Crash") == "tangent://new?title=Crash")
    #expect(app("tangent://tracker.local/issues?ids=TNG-1,TNG-2") == "tangent://issues?ids=TNG-1,TNG-2")
    // Someone typed the prefix in front of the whole address.
    #expect(app("tangent://https://tracker.example/issue/TNG-3") == "tangent://issue/TNG-3")
    // Already an app link, another scheme, or a server address with no page: left alone.
    #expect(app("tangent://issue/TNG-12") == nil)
    #expect(app("tangent://sidebar/issues?team=t1&server=tracker.example") == nil)
    #expect(app("tangent://connect?server=x&token=y") == nil)
    #expect(app("https://tracker.example/issue/TNG-3") == nil)
    #expect(app("tangent://tracker.example/") == nil)
    #expect(PageLink.host(of: URL(string: "tangent://tracker.example:8080/issue/X")!) == "tracker.example:8080")
    #expect(PageLink.host(of: URL(string: "tangent://https://tracker.example/issue/X")!) == "tracker.example")
    #expect(PageLink.sameServer("tracker.example:8080", URL(string: "http://tracker.example:8080")!))
    #expect(!PageLink.sameServer("other.example", URL(string: "http://tracker.example")!))
    #expect(PageLink.sameServer("tracker.example", URL(string: "https://tracker.example/")!))
}

// MOB-09: the sidebar says "Syncing" with a count once changes queue up or sending is slow.
@Test func syncingShowsWhenChangesQueueUpOrSendingIsSlow() {
    #expect(SyncBacklog.label(pending: 0, waiting: 60) == nil)
    #expect(SyncBacklog.label(pending: 1, waiting: 0.5) == nil)              // a normal send
    #expect(SyncBacklog.label(pending: 1, waiting: 2.5) == "Syncing 1")      // slow
    #expect(SyncBacklog.label(pending: 12, waiting: 0) == "Syncing 12")      // many at once
    #expect(SyncBacklog.label(pending: 1200, waiting: 9) == "Syncing 999+")
}

// MOB-06: updates install in the background unless turned off here or by an admin profile.
@Test func automaticUpdatesFollowTheAdminPreference() {
    let d = UserDefaults(suiteName: "tangent.test.updates.\(UUID().uuidString)")!
    #expect(AppUpdatePolicy(defaults: d).automatic)
    d.set(true, forKey: AppUpdatePolicy.disabledKey)
    #expect(!AppUpdatePolicy(defaults: d).automatic)
    d.set(false, forKey: AppUpdatePolicy.disabledKey)
    #expect(AppUpdatePolicy(defaults: d).automatic)
    // The key matches the documented `defaults write … AutoUpdateDisabled -bool YES`.
    #expect(AppUpdatePolicy.disabledKey == "AutoUpdateDisabled")
    // A feed comes from the admin's key, else the bundle's, else none (nothing is checked).
    #expect(AppUpdatePolicy(defaults: d).feedURL(bundleFeed: nil) == nil)
    #expect(AppUpdatePolicy(defaults: d).feedURL(bundleFeed: "https://updates.example/appcast.xml")?.host == "updates.example")
    d.set("http://127.0.0.1:7948/updates/appcast.xml", forKey: AppUpdatePolicy.feedKey)
    #expect(AppUpdatePolicy(defaults: d).feedURL(bundleFeed: "https://updates.example/appcast.xml")?.port == 7948)
    d.set("file:///etc/passwd", forKey: AppUpdatePolicy.feedKey)
    #expect(AppUpdatePolicy(defaults: d).feedURL(bundleFeed: nil) == nil)
}
