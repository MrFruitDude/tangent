import Foundation
import Testing
@testable import TangentKit

@MainActor
private func workspace(settings: Row? = nil) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    var entities: [String: [Row]] = [
        "users": [["id": "me", "name": "Maya Chen", "handle": "maya", "color": "#E5484D"],
                  ["id": "u2", "name": "Jonas Weber", "handle": "jonas", "color": "#3E63DD"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent", "issue_seq": 2]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 2],
            ["id": "s-review", "team_id": "t1", "name": "In Review", "type": "started", "position": 3],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 4],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Unassigned todo", "state_id": "s-todo", "sort_order": 1, "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Jonas's todo", "state_id": "s-todo", "assignee_id": "u2", "sort_order": 2, "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Already started", "state_id": "s-prog", "sort_order": 3, "label_ids": []],
        ],
    ]
    if let settings { entities["user_settings"] = [settings] }
    ws.meId = "me"
    ws.replaceAll(entities: entities, seq: 5)
    return ws
}

// MARK: Self-assigning (PREF-12, PREF-13)

@MainActor
@Test func newIssuesGoToMeOnlyWhenIAskedForIt() throws {
    let off = try workspace()
    let a = off.createIssue(teamId: "t1", title: "No rule")
    #expect(off.issues[a]?.assigneeId == nil)

    let on = try workspace(settings: ["id": "set", "user_id": "me", "assign_on_create": true])
    let b = on.createIssue(teamId: "t1", title: "Mine by default")
    #expect(on.issues[b]?.assigneeId == "me")
    let c = on.createIssue(teamId: "t1", title: "Chosen", assigneeId: "u2")
    #expect(on.issues[c]?.assigneeId == "u2", "a chosen assignee wins")
    #expect(SelfAssign.newIssueAssignee(chosen: nil, settings: on.mySettings, me: "me") == "me")
    #expect(SelfAssign.newIssueAssignee(chosen: nil, settings: on.mySettings, me: nil) == nil)
}

@MainActor
@Test func movingAnUnassignedIssueIntoStartedAssignsMe() throws {
    let off = try workspace()
    off.setState(["i1"], "s-prog")
    #expect(off.issues["i1"]?.assigneeId == nil, "off by default")

    let ws = try workspace(settings: ["id": "set", "user_id": "me", "assign_on_start": true])
    ws.setState(["i1", "i2"], "s-prog")
    #expect(ws.issues["i1"]?.assigneeId == "me")
    #expect(ws.issues["i2"]?.assigneeId == "u2", "someone else's issue keeps its assignee")
    // Moving between two started statuses, or into a non-started one, changes nothing.
    ws.setState(["i3"], "s-review")
    #expect(ws.issues["i3"]?.assigneeId == nil)
    ws.setAssignee(["i1"], nil)
    ws.setState(["i1"], "s-done")
    #expect(ws.issues["i1"]?.assigneeId == nil)
    // A write that sets the assignee itself is left alone.
    ws.updateIssues(["i1"], ["state_id": "s-todo"])
    ws.updateIssues(["i1"], ["state_id": "s-prog", "assignee_id": "u2"])
    #expect(ws.issues["i1"]?.assigneeId == "u2")
    // The rule as a function.
    let s = ws.mySettings
    #expect(SelfAssign.assignsOnMove(assignee: nil, from: .unstarted, to: .started, settings: s, me: "me"))
    #expect(!SelfAssign.assignsOnMove(assignee: nil, from: .started, to: .started, settings: s, me: "me"))
    #expect(!SelfAssign.assignsOnMove(assignee: "u2", from: .backlog, to: .started, settings: s, me: "me"))
    #expect(!SelfAssign.assignsOnMove(assignee: nil, from: .backlog, to: .completed, settings: s, me: "me"))
}

// MARK: Settings and names (PREF-02)

@MainActor
@Test func settingsDefaultAndWriteOneRow() throws {
    let ws = try workspace()
    #expect(ws.mySettingsRow == nil)
    #expect(ws.mySettings.theme == "system" && ws.mySettings.submitKey == .cmdEnter && ws.mySettings.emojiConvert && ws.mySettings.spellCheck)
    ws.updateSettings(["theme": "midnight"])
    ws.updateSettings(["week_start": 1])
    #expect(ws.userSettings.count == 1)
    #expect(ws.mySettings.theme == "midnight")
    #expect(ws.mySettings.weekStart == 1)
}

@MainActor
@Test func peopleShowByHandleWhenIChooseIt() throws {
    let ws = try workspace()
    #expect(ws.users["u2"]?.name == "Jonas Weber")
    ws.updateSettings(["name_display": "handle"])
    #expect(ws.users["u2"]?.name == "jonas")
    #expect(ws.users["u2"]?.fullName == "Jonas Weber")
    ws.updateSettings(["name_display": "full_name"])
    #expect(ws.users["u2"]?.name == "Jonas Weber")
    #expect(ws.handleProblem("Jonas") == "Someone else has that handle.")
    #expect(ws.handleProblem("-x") != nil)
    #expect(ws.handleProblem("maya.c") == nil)
    #expect(Handle.clean(" Maya.C ") == "maya.c")
}

// MARK: Emoticons (PREF-04)

@Test func emoticonsBecomeEmojiAfterASpace() {
    let e = Emoticons.convert("Nice :) ", caret: 8, typed: " ")
    #expect(e?.text == "Nice 🙂 ")
    #expect(e?.selection.location == ("Nice 🙂 " as NSString).length)
    #expect(Emoticons.convert("<3\n", caret: 3, typed: "\n")?.text == "❤️\n")
    #expect(Emoticons.convert(":D ", caret: 3, typed: " ")?.text == "😄 ")
    #expect(Emoticons.convert("Nice :)", caret: 7, typed: " ") == nil, "not until a space follows")
    #expect(Emoticons.convert("see http://x ", caret: 13, typed: " ") == nil, "only whole words")
    #expect(Emoticons.convert("a:) ", caret: 4, typed: " ") == nil)
    #expect(Emoticons.convert("`x :) ", caret: 6, typed: " ") == nil, "not inside inline code")
    #expect(Emoticons.convert("```\nlet a = :) ", caret: 15, typed: " ") == nil, "not inside a code block")
    #expect(Emoticons.convert("```\ncode\n```\nok :) ", caret: 19, typed: " ")?.text == "```\ncode\n```\nok 🙂 ")
}

// MARK: Week start (PREF-03)

@Test func weekStartOrdersDaysAndFindsTheFirstDay() {
    var base = Calendar(identifier: .gregorian)
    base.locale = Locale(identifier: "en_US")
    base.timeZone = TimeZone(identifier: "UTC")!
    #expect(WeekStart.order(0, base: base) == [1, 2, 3, 4, 5, 6, 7])
    #expect(WeekStart.order(1, base: base) == [2, 3, 4, 5, 6, 7, 1])
    #expect(WeekStart.order(6, base: base).first == 7)
    #expect(WeekStart.symbols(1, base: base) == ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"])
    #expect(WeekStart.order(nil, base: base) == [1, 2, 3, 4, 5, 6, 7], "nil keeps the device's calendar")
    // Wednesday 2026-12-09.
    let wed = Date(timeIntervalSince1970: 1_796_774_400)
    let iso = ISO8601DateFormatter()
    #expect(iso.string(from: WeekStart.startOfWeek(wed, weekStart: 1, base: base)) == "2026-12-07T00:00:00Z")
    #expect(iso.string(from: WeekStart.startOfWeek(wed, weekStart: 0, base: base)) == "2026-12-06T00:00:00Z")
    #expect(iso.string(from: WeekStart.startOfWeek(wed, weekStart: 6, base: base)) == "2026-12-05T00:00:00Z")
}

// MARK: Themes (PREF-08, PREF-09)

@Test func themesResolvePresetsSystemAndCustom() {
    var s = UserSettings.defaults(userId: "me")
    var c = ThemeChoice.resolve(s)
    #expect(c.forcedDark == nil && c.light == ThemePresets.light[0].palette && c.dark == ThemePresets.dark[0].palette)
    s.lightTheme = "paper"; s.darkTheme = "midnight"
    c = ThemeChoice.resolve(s)
    #expect(c.forcedDark == nil && c.light[.accent] == 0xB5651D && c.dark[.panel] == 0x0C1020)
    s.theme = "graphite"
    c = ThemeChoice.resolve(s)
    #expect(c.forcedDark == true && c.dark[.accent] == 0x4CC38A)
    s.theme = "frost"
    #expect(ThemeChoice.resolve(s).forcedDark == false)
    s.theme = "custom"; s.customTheme = "tangent-theme:1:dark:101418:ff7a59:40"
    c = ThemeChoice.resolve(s)
    #expect(c.forcedDark == true && c.dark[.panel] == 0x101418 && c.dark[.accent] == 0xFF7A59)
    #expect(ThemePresets.all.count == 6)
}

@Test func customThemeStringsRoundTripAndDerive() {
    let t = CustomTheme(dark: false, base: 0xFAF7F2, accent: 0x2F7DD3, contrast: 60)
    #expect(t.string == "tangent-theme:1:light:faf7f2:2f7dd3:60")
    #expect(CustomTheme(string: "  tangent-theme:1:light:FAF7F2:2F7DD3:60\n") == t, "pasted text with spaces and capitals")
    #expect(CustomTheme(string: "tangent-theme:1:light:faf7f2:2f7dd3:160") == nil)
    #expect(CustomTheme(string: "tangent-theme:2:light:faf7f2:2f7dd3:60") == nil)
    #expect(CustomTheme(string: "nonsense") == nil)
    let p = t.palette
    #expect(p[.panel] == 0xFAF7F2 && p[.accent] == 0x2F7DD3 && !p.dark)
    // Text is dark on a light base, and higher contrast moves it further from the base.
    let low = CustomTheme(dark: false, base: 0xFAF7F2, accent: 0x2F7DD3, contrast: 0).palette
    #expect(p[.text] & 0xFF < low[.text] & 0xFF)
    #expect(CustomTheme.mix(0x000000, 0xFFFFFF, 0.5) == 0x808080)
}

@Test func ribbonAccentsStayReadableOnDefaultThemes() {
    for preset in [ThemePresets.light[0], ThemePresets.dark[0]] {
        let palette = preset.palette
        let fill = palette.dark ? SharedLook.accentFill.dark : SharedLook.accentFill.light
        #expect(SharedLook.contrast(palette[.accent], palette[.panel]) >= 4.5)
        #expect(SharedLook.contrast(0xFFFFFF, fill) >= 4.5)
    }
}
