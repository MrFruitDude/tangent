import Foundation
import Testing
@testable import TangentKit

// Wave 10 fix pass: the client defects the verifiers found. Each test names the line that failed before the fix.

private let utc: Calendar = {
    var c = Calendar(identifier: .gregorian)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()

private func date(_ s: String) -> Date { ISO8601DateFormatter().date(from: s)! }

// MARK: 1. Automation ownership and private run details

/// Sam owns the automation; Maya is a member, Ada an admin.
@MainActor private func ownershipFixture(me: String) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "sam", "name": "Sam", "role": "member", "active": true], ["id": "maya", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "ada", "name": "Ada", "role": "admin", "active": true]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering"]],
        "team_members": [["id": "m1", "team_id": "eng", "user_id": "sam", "role": "member"], ["id": "m2", "team_id": "eng", "user_id": "maya", "role": "member"]],
        "automations": [["id": "a1", "name": "Bug triage", "team_id": "eng", "enabled": true, "draft": false, "owner_id": "sam",
                         "trigger": ["type": "webhook"], "instructions": "Triage it", "access": ["write": true, "teams": .null]]],
        "automation_runs": [
            // As the owner gets it.
            ["id": "r-full", "automation_id": "a1", "trigger_kind": "webhook", "trigger": ["label": "Webhook"], "status": "succeeded", "created_at": "2026-12-09T09:00:00.000Z",
             "actions": [["tool": "update_issue", "label": "Updating ENG-1", "state": "done", "detail": "Priority high", "dry": false]],
             "summary": ["changed": [["action": "updated", "kind": "issue", "label": "ENG-1", "dry": false]], "posted": []], "outcome": "Done."],
            // As everyone else gets it: status, timing and trigger only.
            ["id": "r-hidden", "automation_id": "a1", "trigger_kind": "webhook", "trigger": ["label": "Webhook"], "status": "succeeded", "created_at": "2026-12-09T10:00:00.000Z",
             "started_at": "2026-12-09T10:00:00.000Z", "finished_at": "2026-12-09T10:00:05.000Z"],
            ["id": "r-nulls", "automation_id": "a1", "trigger_kind": "webhook", "status": "failed", "created_at": "2026-12-09T11:00:00.000Z",
             "actions": .null, "summary": .null, "outcome": .null],
            ["id": "r-queued", "automation_id": "a1", "trigger_kind": "webhook", "status": "queued", "created_at": "2026-12-09T12:00:00.000Z"],
        ],
    ], seq: 1)
    ws.meId = me
    return ws
}

@MainActor @Test func editingSomeoneElsesAutomationAsksBeforeItBecomesYours() throws {
    let ws = try ownershipFixture(me: "maya")
    let a = try #require(ws.automation("a1"))
    // A name or description is no reason to move ownership.
    #expect(AutomationOwnership.decision(ws, automation: a, changes: ["name": "Triage"]) == .save)
    // Instructions, trigger or access: confirm first; members get no "keep owner".
    for field in ["instructions", "trigger", "access"] {
        #expect(AutomationOwnership.decision(ws, automation: a, changes: [field: "x"]) == .confirm(message: AutomationOwnership.transferMessage, keepOwnerLabel: nil), "\(field)")
    }
    #expect(AutomationOwnership.transferMessage == "Saving makes this automation yours. It will run with your access.")
    // Admins may keep the owner, which sends keep_owner.
    let asAdmin = try ownershipFixture(me: "ada")
    #expect(AutomationOwnership.decision(asAdmin, automation: a, changes: ["instructions": "x"]) == .confirm(message: AutomationOwnership.transferMessage, keepOwnerLabel: "Keep Sam as owner"))
    #expect(AutomationOwnership.saveFields(["instructions": "x"], keepOwner: true)["keep_owner"] == .bool(true))
    #expect(AutomationOwnership.saveFields(["instructions": "x"], keepOwner: false)["keep_owner"] == nil)
    // The owner edits freely.
    let asOwner = try ownershipFixture(me: "sam")
    #expect(AutomationOwnership.decision(asOwner, automation: a, changes: ["instructions": "x"]) == .save)
    // After the save, the note names the new owner the server answered with.
    #expect(AutomationOwnership.savedNotice(ws, automation: a, previousOwner: "sam") == "Saved.")
    var moved = a
    moved.ownerId = "maya"
    #expect(AutomationOwnership.savedNotice(ws, automation: moved, previousOwner: "sam") == "Saved. You now own this automation; it runs with your access.")
    #expect(AutomationOwnership.dryRunNotice.contains("with your access"))
}

@MainActor @Test func runsWithoutTheirDetailsShowOnlyStatusTimingAndTrigger() throws {
    let ws = try ownershipFixture(me: "maya")
    let a = try #require(ws.automation("a1"))
    #expect(!AutomationOwnership.seesRunDetails(ws, automation: a))
    #expect(AutomationOwnership.seesRunDetails(try ownershipFixture(me: "ada"), automation: a))
    #expect(AutomationOwnership.seesRunDetails(try ownershipFixture(me: "sam"), automation: a))
    let runs = Dictionary(uniqueKeysWithValues: AutomationRules.runs(ws, of: "a1").map { ($0.id, $0) })
    let hidden = try #require(runs["r-hidden"])
    // Before the fix this read "No actions" and the pane drew empty Changes and Messages panels.
    #expect(!hidden.hasDetails && hidden.summaryLine == "")
    // Wave 18: anyone who sees a run may ask about it; the server answers with what they see.
    #expect(AutomationRunSection.sections(hidden, seesDetails: false) == [.hiddenNote, .ask])
    #expect(AutomationRunSection.sections(try #require(runs["r-nulls"]), seesDetails: false) == [.hiddenNote, .ask])
    #expect(AutomationRunSection.sections(try #require(runs["r-queued"]), seesDetails: false) == [.ask], "a queued run shows its status, and may be asked about")
    let full = try #require(runs["r-full"])
    #expect(full.hasDetails && full.summaryLine == "1 change")
    #expect(AutomationRunSection.sections(full, seesDetails: true) == [.steps, .changes, .messages, .answer, .ask])
}

// MARK: 2. Skills permission: one setting, `skill_management`

@MainActor private func skillTeam(me: String, _ team: Row) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    var t = team
    t["id"] = "tng"; t["key"] = "TNG"; t["name"] = "Tangent"
    ws.replaceAll(entities: [
        "users": [["id": "adam", "name": "Adam", "role": "admin", "active": true], ["id": "tom", "name": "Tom", "role": "member", "active": true],
                  ["id": "mia", "name": "Mia", "role": "member", "active": true]],
        "teams": [t],
        "team_members": [["id": "m-tom", "team_id": "tng", "user_id": "tom", "role": "owner"], ["id": "m-mia", "team_id": "tng", "user_id": "mia", "role": "member"]],
    ], seq: 1)
    ws.meId = me
    return ws
}

@MainActor @Test func skillManagementIsTheOneSkillsPermission() throws {
    // skill_management wins over the old flag, both ways. Before the fix the first line was false
    // (the app read agent_skills_owner_only).
    #expect(try skillTeam(me: "mia", ["skill_management": "members", "agent_skills_owner_only": true]).mayManageAgentSkills(team: "tng"))
    #expect(try !skillTeam(me: "mia", ["skill_management": "owners", "agent_skills_owner_only": false]).mayManageAgentSkills(team: "tng"))
    #expect(try skillTeam(me: "tom", ["skill_management": "owners"]).mayManageAgentSkills(team: "tng"))
    // An older server without skill_management: the old flag still counts.
    let old = try skillTeam(me: "mia", ["agent_skills_owner_only": true])
    #expect(!old.mayManageAgentSkills(team: "tng"))
    #expect(AutomationRules.teamRule(old, team: "tng", key: "skill_management") == "owners")
    #expect(AutomationRules.teamRule(try skillTeam(me: "mia", [:]), team: "tng", key: "skill_management") == "members")
    // Admins manage a team's skills without being in it.
    #expect(try skillTeam(me: "adam", ["skill_management": "owners"]).mayManageAgentSkills(team: "tng"))
}

// MARK: 3. Orphaned composer drafts (AI-59)

private func draft(_ id: String, name: String, chat: String? = nil, updated: String, published: Bool = false) -> AgentProjectDraft {
    var d = AgentProjectDraft(id: id, name: name)
    d.chatId = chat; d.updatedAt = updated; d.projectId = published ? "p-\(id)" : nil
    return d
}

@Test func historyListsUnpublishedDraftsAndReopensThem() async throws {
    let now = date("2026-12-09T15:00:00Z")
    let chats = [
        AgentChat(id: "c1", title: "Plain chat", updatedAt: "2026-12-09T09:00:00.000Z"),
        AgentChat(id: "c2", title: "Plan Safari", updatedAt: "2026-12-09T08:00:00.000Z", projectDraftId: "d1"),
        AgentChat(id: "c3", title: "Shipped plan", updatedAt: "2026-12-08T08:00:00.000Z", projectDraftId: "d3"),
        AgentChat(id: "c4", title: "About an issue", updatedAt: "2026-12-01T08:00:00.000Z", contexts: ["issue:i1"]),
    ]
    let drafts = [draft("d1", name: "Safari", chat: "c2", updated: "2026-12-09T08:00:00.000Z"),
                  draft("d2", name: "", updated: "2026-12-09T12:00:00.000Z"),  // orphaned: no chat
                  draft("d3", name: "Shipped", chat: "c3", updated: "2026-12-08T08:00:00.000Z", published: true)]
    let h = AgentRules.history(chats, drafts: drafts, now: now, calendar: utc)
    // Before the fix the orphan d2 appeared nowhere: history listed chats only.
    #expect(h.map(\.title) == ["Drafts", "Today", "Yesterday", "Previous 30 days"])
    #expect(h[0].items.map(\.id) == ["draft:d2", "draft:d1"])
    #expect(h[1].items.map(\.id) == ["chat:c1"], "the draft's chat is reached through its draft")
    #expect(h[2].items.map(\.id) == ["chat:c3"], "published drafts' chats stay where they were")
    #expect(AgentRules.draftTitle(drafts[1]) == "Untitled project")
    // On a page with related chats, those come first, then Drafts.
    #expect(AgentRules.history(chats, drafts: drafts, now: now, calendar: utc, page: "issue:i1").map(\.title).prefix(2) == [AgentRules.relatedTitle, "Drafts"])
    #expect(AgentRules.history(chats, drafts: [], now: now, calendar: utc).map(\.title) == ["Today", "Yesterday", "Previous 30 days"])

    // Reopening: an orphan gets the blank tab; a draft whose chat is open activates that tab.
    var s = AgentChatState()
    s.ensureTab()
    s.showHistory = true
    #expect(s.showDraft(drafts[1]) == nil)
    #expect(s.tabs.count == 1 && s.currentTab?.projectDraftId == "d2" && s.currentTab?.title == "New project" && !s.showHistory && s.projectDraft?.id == "d2")
    s.showChat(id: "c2", title: "Plan Safari")
    #expect(s.tabs.count == 2)
    s.activeTab = 0
    #expect(s.showDraft(drafts[0]) == "c2")
    #expect(s.activeTab == 1 && s.tabs[1].projectDraftId == "d1")
    #expect(s.showDraft(drafts[1]) == nil && s.activeTab == 0, "its own tab again")

    // An older server without the list answers 404 (or 405): no drafts, no error.
    let none: [AgentProjectDraft] = try await AgentAPI.orEmptyWhenMissing { throw Membership.Failure(status: 404, message: "Not found") }
    #expect(none.isEmpty)
    await #expect(throws: Membership.Failure.self) {
        let _: [AgentProjectDraft] = try await AgentAPI.orEmptyWhenMissing { throw Membership.Failure(status: 500, message: "boom") }
    }
}

// MARK: 4. Chat tabs stay readable (AI-03)

@Test func chatTabsKeepAReadableWidthAndScroll() {
    var s = AgentChatState()
    s.ensureTab()
    s.chatStarted(id: "c1", title: "Find login bugs in the Safari build please")
    // Before the fix the label was cut at 22 characters ("Find login bugs in th…").
    #expect(s.tabs[0].label == "Find login bugs in the Safari build please")
    #expect(AgentTab(title: "  ").label == "New chat")
    // Four tabs in a 400-point strip: each keeps its minimum (~12 characters) and the strip scrolls.
    #expect(AgentTabLayout.width(available: 400, count: 4) == AgentTabLayout.minWidth)
    #expect(AgentTabLayout.scrolls(available: 400, count: 4))
    #expect(AgentTabLayout.minWidth >= 12 * 6.6 + 16 + 30)
    // Two share the room; one stops at the maximum.
    #expect(AgentTabLayout.width(available: 400, count: 2) == 199 && !AgentTabLayout.scrolls(available: 400, count: 2))
    #expect(AgentTabLayout.width(available: 400, count: 1) == AgentTabLayout.maxWidth && !AgentTabLayout.scrolls(available: 400, count: 1))
}

// MARK: 5. Unread after the upgrade

@Test func chatsFromBeforeTheUpgradeReadAsRead() throws {
    let baseline = date("2026-12-09T10:00:00Z")
    let old = AgentChat(id: "old", title: "Old", updatedAt: "2026-12-01T08:00:00.000Z", unread: true)
    let fresh = AgentChat(id: "new", title: "New", updatedAt: "2026-12-09T12:00:00.000Z", unread: true)
    let seen = AgentChat(id: "seen", title: "Seen", updatedAt: "2026-12-09T12:00:00.000Z", unread: false)
    var s = AgentChatState()
    s.chats = [old, fresh, seen]
    s.unreadBaseline = baseline
    for c in s.chats { s.showChat(id: c.id, title: c.title) }
    s.activeTab = 2
    s.open = true
    // Before the fix the pre-upgrade chat's tab was flagged unread.
    #expect(!s.flags(0).unread)
    #expect(s.flags(1).unread)
    #expect(AgentUnreadBaseline.staleUnread(s.chats, baseline: baseline) == ["old"])
    // No baseline yet: trust the server.
    #expect(AgentUnreadBaseline.isUnread(old, baseline: nil))
    // The baseline is the first launch, stored once.
    let defaults = try #require(UserDefaults(suiteName: "wave10-unread-\(UUID().uuidString)"))
    #expect(AgentUnreadBaseline.baseline(defaults, now: baseline) == baseline)
    #expect(AgentUnreadBaseline.baseline(defaults, now: date("2026-12-20T10:00:00Z")) == baseline)
}

// MARK: 6. Slash menu keyboard (AI-10)

@Test func slashMenuMovesWithArrowsPicksWithReturnAndClosesWithEscape() {
    var s = AgentChatState()
    s.skills = [AgentSkill(id: "1", name: "Release notes", command: "release-notes"), AgentSkill(id: "2", name: "Weekly bugs", command: "weekly-bugs"),
                AgentSkill(id: "3", name: "Retro", command: "retro")]
    s.draft = "hello"
    #expect(s.slashMenu == nil && s.slashKey(.down) == .passThrough && s.slashKey(.returnKey) == .passThrough)
    s.draft = "/re"
    #expect(s.slashMenu?.map(\.command) == ["release-notes", "retro"])
    // Nothing highlighted: Return sends what was typed.
    #expect(s.slashHighlighted == nil && s.slashKey(.returnKey) == .passThrough)
    // ↓ ↓ wraps, ↑ goes back.
    #expect(s.slashKey(.down) == .handled && s.slashHighlighted == 0)
    #expect(s.slashKey(.down) == .handled && s.slashHighlighted == 1)
    #expect(s.slashKey(.down) == .handled && s.slashHighlighted == 0)
    #expect(s.slashKey(.up) == .handled && s.slashHighlighted == 1)
    // Return picks the highlighted skill.
    #expect(s.slashKey(.returnKey) == .handled && s.draft == "/retro ")
    #expect(s.slashMenu == nil, "a space ends the command")
    // Typing again resets the highlight.
    s.draft = "/"
    #expect(s.slashMenu?.count == 3 && s.slashHighlighted == nil)
    _ = s.slashKey(.up)
    #expect(s.slashHighlighted == 2)
    s.draft = "/w"
    #expect(s.slashHighlighted == nil)
    // Esc closes it until the text changes.
    #expect(s.slashKey(.escape) == .handled && s.slashMenu == nil)
    #expect(s.slashKey(.escape) == .passThrough)
    s.draft = "/we"
    #expect(s.slashMenu?.map(\.command) == ["weekly-bugs"])
}

// MARK: 7. One place for the GitHub account link

@Test func connectedAccountsLiveOnlyInAccountSettings() {
    #expect(PersonalSettingsLayout.Page.allCases.filter { PersonalSettingsLayout.shows(.connectedAccounts, on: $0) } == [.account])
}

// MARK: 8. GitHub repository lists are not for guests

@Test func guestsDontSeeGitHubRepositoriesAndA403IsQuiet() {
    let guest = User(row: ["id": "g", "name": "Gus", "role": "guest", "active": true])
    let member = User(row: ["id": "m", "name": "Mia", "role": "member", "active": true])
    #expect(!GitHubSettingsAccess.showsRepositories(guest))
    #expect(GitHubSettingsAccess.showsRepositories(member))
    #expect(!GitHubSettingsAccess.showsRepositories(nil))
    let forbidden = GitHubSettingsAccess.failureNote(Membership.Failure(status: 403, message: "Forbidden"))
    #expect(forbidden.forbidden && forbidden.message == nil)
    let broken = GitHubSettingsAccess.failureNote(Membership.Failure(status: 500, message: "boom"))
    #expect(!broken.forbidden && broken.message == "boom")
}
