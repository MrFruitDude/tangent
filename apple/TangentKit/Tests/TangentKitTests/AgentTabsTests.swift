import Foundation
import Testing
@testable import TangentKit

private func decode<T: Decodable>(_ t: T.Type, _ s: String) throws -> T {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    return try d.decode(T.self, from: Data(s.utf8))
}

private let utc: Calendar = {
    var c = Calendar(identifier: .gregorian)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()

private func chat(_ id: String, _ updated: String, contexts: [String] = [], unread: Bool = false, status: String = "idle") -> AgentChat {
    AgentChat(id: id, title: "Chat \(id)", status: status, createdAt: updated, updatedAt: updated, unread: unread, contexts: contexts)
}

// AI-04: history by age, chats about the page on screen first.
@Test func agentHistoryBucketsByAgeWithPageRelevantChatsFirst() throws {
    let now = ISO8601DateFormatter().date(from: "2026-12-09T15:00:00Z")!
    let chats = [
        chat("today", "2026-12-09T09:00:00.000Z"),
        chat("today-issue", "2026-12-09T08:00:00.000Z", contexts: ["issue:i1"]),
        chat("yesterday", "2026-12-08T20:00:00.000Z"),
        chat("week", "2026-12-04T10:00:00.000Z", contexts: ["project:p1"]),
        chat("month", "2026-11-20T10:00:00.000Z"),
        chat("old-issue", "2026-06-01T10:00:00.000Z", contexts: ["project:p9", "issue:i1"]),
        chat("old", "2026-01-01T10:00:00.000Z"),
    ]
    // No page: age only.
    let plain = AgentRules.historySections(chats, now: now, calendar: utc)
    #expect(plain.map(\.title) == ["Today", "Yesterday", "Previous 7 days", "Previous 30 days", "Older"])
    #expect(plain[0].chats.map(\.id) == ["today", "today-issue"])
    #expect(plain[4].chats.map(\.id) == ["old-issue", "old"])
    // On issue i1: its chats, however old, lead under their own heading and leave their age bucket.
    let onIssue = AgentRules.historySections(chats, now: now, calendar: utc, page: "issue:i1")
    #expect(onIssue.map(\.title) == [AgentRules.relatedTitle, "Today", "Yesterday", "Previous 7 days", "Previous 30 days", "Older"])
    #expect(onIssue[0].chats.map(\.id) == ["today-issue", "old-issue"])
    #expect(onIssue[1].chats.map(\.id) == ["today"])
    #expect(onIssue[5].chats.map(\.id) == ["old"])
    // A page nothing was asked about adds no section; an emptied age bucket disappears.
    #expect(AgentRules.historySections(chats, now: now, calendar: utc, page: "document:d1").map(\.title) == plain.map(\.title))
    let onProject = AgentRules.historySections(chats, now: now, calendar: utc, page: "project:p1")
    #expect(onProject.map(\.title) == [AgentRules.relatedTitle, "Today", "Yesterday", "Previous 30 days", "Older"])
}

// AI-03: several chats as tabs, unread and busy marks.
@Test func agentTabsOpenSwitchCloseAndFlagUnreadAndBusyChats() {
    var s = AgentChatState()
    s.ensureTab()
    #expect(s.tabs.count == 1 && s.currentTab?.isBlank == true)
    // The first message turns the blank tab into that chat.
    s.chatStarted(id: "c1", title: "Find login bugs in the Safari build please")
    #expect(s.tabs[0].chatId == "c1" && s.tabs[0].label == "Find login bugs in the Safari build please")
    // New chat: a second tab; a second "new" while it's blank reuses it.
    s.newTab()
    s.newTab()
    #expect(s.tabs.count == 2 && s.activeTab == 1)
    // Opening a chat from history fills the blank tab; opening an open chat switches to it.
    s.showChat(id: "c2", title: "Roadmap")
    #expect(s.tabs.count == 2 && s.tabs[1].chatId == "c2")
    s.showChat(id: "c1", title: "Login")
    #expect(s.activeTab == 0 && s.tabs.count == 2)
    s.showChat(id: "c3", title: "Plan")
    #expect(s.tabs.map(\.chatId) == ["c1", "c2", "c3"] && s.activeTab == 2)

    // Flags come from the chat list: c2 answered while away, c3 is working.
    s.open = true
    s.chats = [chat("c1", "", unread: true), chat("c2", "", unread: true, status: "idle"), chat("c3", "", status: "working")]
    s.activeTab = 0
    #expect(s.flags(0) == AgentTabFlags(unread: false, busy: false), "the tab in view is never unread")
    #expect(s.flags(1) == AgentTabFlags(unread: true, busy: false))
    #expect(s.flags(2) == AgentTabFlags(unread: false, busy: true))
    // With the panel closed even the active tab shows its unread answer.
    s.open = false
    #expect(s.flags(0).unread)
    // The chat on screen decides its own busy mark.
    s.activeTab = 2
    s.chat = chat("c3", "", status: "idle")
    #expect(!s.flags(2).busy)

    // Closing: neighbours shift, the last tab leaves a blank one.
    s.activeTab = 1
    let closedOther = s.closeTab(0)
    #expect(!closedOther)
    #expect(s.tabs.map(\.chatId) == ["c2", "c3"] && s.activeTab == 0)
    let closedActive = s.closeTab(0)
    #expect(closedActive)
    #expect(s.tabs.map(\.chatId) == ["c3"] && s.activeTab == 0)
    s.closeTab(0)
    #expect(s.tabs.count == 1 && s.tabs[0].isBlank)
    // Tabs belong to the account.
    s.resetForAccount()
    #expect(s.tabs.isEmpty && s.isEmpty)
}

@Test func agentChatListDecodesUnreadContextsDraftsAndSearchHits() throws {
    let list = try decode([AgentChat].self, #"""
    [{"id":"c1","title":"Plan Safari","status":"idle","created_at":"","updated_at":"","preview":"ok","unread":true,"contexts":["project_draft:d1"],"project_draft_id":"d1"},
     {"id":"c2","title":"Old","status":"working","created_at":"","updated_at":"","snippet":"…Safari breaks…"}]
    """#)
    #expect(list[0].unread == true && list[0].contexts == ["project_draft:d1"] && list[0].projectDraftId == "d1")
    #expect(list[1].unread == nil && list[1].snippet == "…Safari breaks…" && list[1].working)
    var s = AgentChatState()
    s.showChat(id: "c1", title: "New chat")
    s.chats = list
    s.refreshTabTitles()
    #expect(s.tabs[0].title == "Plan Safari" && s.tabs[0].projectDraftId == "d1")
}

// AI-08..10: skills, slash commands.
@Test func agentSkillsDecodeSortAndCompleteSlashCommands() throws {
    let skills = try decode([AgentSkill].self, #"""
    [{"id":"s2","name":"Release notes","command":"release-notes","description":"","instructions":"Draft","scope":"team","team":{"id":"t1","key":"TNG","name":"Tangent"},"owner_id":"u2","owner_name":"Adam","can_edit":false},
     {"id":"s1","name":"Weekly bug summary","command":"weekly-bug-summary","description":"Bugs","instructions":"1. Search","scope":"personal","team":null,"owner_id":"u1","owner_name":"Mia","can_edit":true},
     {"id":"s3","name":"Retro notes","command":"retro-notes","description":"","instructions":"x","scope":"personal","team":null,"owner_id":"u1","can_edit":true}]
    """#)
    #expect(skills[0].isTeam && skills[0].team?.key == "TNG" && !skills[0].canEdit)
    #expect(AgentSkillRules.sorted(skills).map(\.command) == ["retro-notes", "weekly-bug-summary", "release-notes"])
    #expect(AgentSkillRules.command(for: "  Weekly bug summary!! ") == "weekly-bug-summary")
    #expect(AgentSkillRules.command(for: "Release notes (draft)") == "release-notes-draft")
    // Typing "/re" offers commands starting with it, personal first; a space ends the menu.
    #expect(AgentSkillRules.typedCommand("/re") == "re")
    #expect(AgentSkillRules.typedCommand("/release-notes for TNG") == nil)
    #expect(AgentSkillRules.typedCommand("hello") == nil)
    #expect(AgentSkillRules.suggestions(skills, typed: "re").map(\.command) == ["retro-notes", "release-notes"])
    #expect(AgentSkillRules.suggestions(skills, typed: "bug").map(\.command) == ["weekly-bug-summary"])
    #expect(AgentSkillRules.suggestions(skills, typed: "").count == 3)
    #expect(AgentSkillRules.pick(skills[0]) == "/release-notes ")
    #expect(AgentSkillRules.saveRequest(teamKey: "TNG") == "Save this chat as a new skill shared with the TNG team.")
    #expect(AgentSkillRules.saveRequest(teamKey: nil) == "Save this chat as a new personal skill.")
}

// AI-59: the composer's draft and autosave.
@Test func agentProjectDraftsAutosaveOnlyWhatChangedAndArriveLive() throws {
    let d = try decode(AgentProjectDraft.self, #"""
    {"id":"d1","chat_id":"c1","name":"Safari","brief":"Fix login","plan":"","team_ids":["t1"],"milestones":[{"name":"Beta","target_date":"2027-02-01"},{"name":"GA","target_date":null}],"target_date":null,"project_id":null,"created_at":"","updated_at":""}
    """#)
    #expect(d.milestones.map(\.name) == ["Beta", "GA"] && d.milestones[0].targetDate == "2027-02-01" && !d.published)
    #expect(AgentComposerRules.autosaveBody(saved: d, edited: d) == nil)
    var e = d
    e.plan = "1. Reproduce"
    e.targetDate = "2027-03-01"
    let body = AgentComposerRules.autosaveBody(saved: d, edited: e)
    #expect(Set(body?.keys.map { $0 } ?? []) == ["plan", "target_date"])
    #expect(AgentComposerRules.canPublish(d))
    var nameless = d
    nameless.name = "  "
    #expect(!AgentComposerRules.canPublish(nameless))
    #expect(AgentComposerRules.savedNote(d, pending: true) == "Saving…" && AgentComposerRules.savedNote(d, pending: false) == "Draft saved")
    // The agent's edits stream in as `draft` events.
    let ev = AgentEvent.parse(Data(#"{"type":"draft","draft":{"id":"d1","name":"Safari login","brief":"b","plan":"p","team_ids":[],"milestones":[],"project_id":"p1"}}"#.utf8))
    guard case .draft(let live) = ev else { Issue.record("not a draft event"); return }
    #expect(live.name == "Safari login" && live.published)
    // A new composer tab carries its draft.
    var s = AgentChatState()
    s.newTab(projectDraftId: "d1", title: "New project")
    #expect(s.currentTab?.projectDraftId == "d1" && !(s.currentTab?.isBlank ?? true))
}

// AI-14: the agent as the new-tab home.
@Test func agentAsDefaultHome() {
    #expect(AgentHome.opensAgent(defaultHome: "agent"))
    #expect(!AgentHome.opensAgent(defaultHome: nil) && !AgentHome.opensAgent(defaultHome: "inbox"))
}

// AI-09: who manages a team's skills, as the server decides it.
@MainActor private func skillsFixture(me: String, ownerOnly: Bool) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [
            ["id": "adam", "name": "Adam", "email": "adam@x.com", "role": "admin", "active": true],
            ["id": "tom", "name": "Tom", "email": "tom@x.com", "role": "member", "active": true],
            ["id": "mia", "name": "Mia", "email": "mia@x.com", "role": "member", "active": true],
            ["id": "gus", "name": "Gus", "email": "gus@x.com", "role": "guest", "active": true],
            ["id": "nia", "name": "Nia", "email": "nia@x.com", "role": "member", "active": true],
        ],
        "teams": [
            ["id": "tng", "key": "TNG", "name": "Tangent", "issue_seq": 0, "agent_skills_owner_only": .bool(ownerOnly)],
            ["id": "old", "key": "OLD", "name": "Old", "issue_seq": 0, "retired_at": "2026-11-01T00:00:00.000Z"],
        ],
        "team_members": [
            ["id": "m-tom", "team_id": "tng", "user_id": "tom", "role": "owner"],
            ["id": "m-mia", "team_id": "tng", "user_id": "mia", "role": "member"],
            ["id": "m-gus", "team_id": "tng", "user_id": "gus", "role": "member"],
            ["id": "m-mia-old", "team_id": "old", "user_id": "mia", "role": "owner"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func agentSkillsManagementFollowsTheTeamSetting() throws {
    for (me, open, ownersOnly) in [("adam", true, true), ("tom", true, true), ("mia", true, false), ("gus", false, false), ("nia", false, false)] {
        #expect(try skillsFixture(me: me, ownerOnly: false).mayManageAgentSkills(team: "tng") == open, "\(me), members manage")
        #expect(try skillsFixture(me: me, ownerOnly: true).mayManageAgentSkills(team: "tng") == ownersOnly, "\(me), owners only")
    }
    #expect(try skillsFixture(me: "mia", ownerOnly: true).agentSkillsOwnerOnly(team: "tng"))
    #expect(try !skillsFixture(me: "mia", ownerOnly: false).mayManageAgentSkills(team: "old"), "retired teams take no changes")
}
