import Foundation
import Testing
@testable import TangentKit

// Defects wave 7's verifiers found.

@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "me"
    ws.replaceAll(entities: [
        "users": [["id": "me", "name": "Maya Chen", "handle": "maya"], ["id": "u2", "name": "Jonas Weber", "handle": "jonas"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent", "issue_seq": 3]],
        "workflow_states": [["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Only a suggested PR", "state_id": "s-todo", "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "A linked PR", "state_id": "s-todo", "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Only a dismissed PR", "state_id": "s-todo", "label_ids": []],
        ],
        "attachments": [
            ["id": "a1", "issue_id": "i1", "kind": "pull_request", "url": "https://github.com/o/r/pull/1", "title": "Guess", "metadata": ["state": "open", "link": "suggested"]],
            ["id": "a2", "issue_id": "i2", "kind": "pull_request", "url": "https://github.com/o/r/pull/2", "title": "Fix", "metadata": ["state": "open", "link": "closes"]],
            ["id": "a3", "issue_id": "i3", "kind": "pull_request", "url": "https://github.com/o/r/pull/3", "title": "No", "metadata": ["state": "open", "link": "dismissed"]],
            ["id": "a4", "issue_id": "i2", "kind": "link", "url": "https://example.com", "title": "Doc", "metadata": [:]],
        ],
        "initiatives": [["id": "n1", "name": "Ship apps", "status": "active", "priority": 1, "sort_order": 1, "created_at": "2026-10-01T00:00:00.000Z"]],
    ], seq: 5)
    return ws
}

private let issueObject = MarkdownBlocks.MentionObject(kind: .issue, label: "TNG-1 Login", detail: "Todo", url: "tangent://issue/TNG-1")
private func mention(_ s: String) -> MarkdownBlocks.MentionObject? { MarkdownBlocks.pastedIssueKey(s) == "TNG-1" ? issueObject : nil }
private func at(_ n: Int) -> NSRange { NSRange(location: n, length: 0) }

// MARK: Paste (EDIT-24, EDIT-11, EDIT-20)

@Test func tabIndentedCodeAndSingleLinesPasteLiterally() {
    // Before: tableFromTSV turned any text with a tab into a table.
    #expect(MarkdownBlocks.tableFromTSV("\tlet a = 1\n\tlet b = 2") == nil, "a leading tab is indentation")
    #expect(MarkdownBlocks.tableFromTSV("func f() {\n\treturn 1\n}") == nil, "indented code")
    #expect(MarkdownBlocks.tableFromTSV("name\tvalue") == nil, "one line is not a table")
    #expect(MarkdownBlocks.tableFromTSV("a\tb\tc\nd\te") == nil, "rows of different widths are not a grid")
    #expect(MarkdownBlocks.tableFromTSV("a\tb\nc\td\n") == "| a   | b   |\n| --- | --- |\n| c   | d   |", "a real grid still is")
    #expect(MarkdownBlocks.pasteMeaning("", selection: at(0), pasted: "\tindented\n\tcode") == .literal)
}

@Test func pastesInsideCodeStayLiteral() {
    let fenced = "```\n\n```"
    let inFence = at(4)
    #expect(MarkdownBlocks.inCode(fenced, at: 4))
    // Before: a TSV pasted inside a code block became a table.
    #expect(MarkdownBlocks.pasteMeaning(fenced, selection: inFence, pasted: "a\tb\nc\td") == .literal)
    #expect(MarkdownBlocks.pasteMeaning(fenced, selection: inFence, pasted: "TNG-1", mention: mention) == .literal, "no mention in code")
    #expect(MarkdownBlocks.pasteMeaning(fenced, selection: inFence, pasted: "https://youtu.be/abc") == .literal, "no preview line in code")
    let inline = "see `"
    #expect(MarkdownBlocks.inCode(inline, at: 5))
    #expect(MarkdownBlocks.pasteMeaning(inline, selection: at(5), pasted: "TNG-1", mention: mention) == .literal, "inside inline code")
    #expect(!MarkdownBlocks.inCode("a `b` c", at: 7), "after a closed span")
    #expect(MarkdownBlocks.inCode("a ``b ` c", at: 9), "a double-backtick span stays open past a single backtick")
    #expect(!MarkdownBlocks.inCode("```\ncode\n```\n", at: 13), "after the closing fence")
    // Outside code the block meanings still apply.
    #expect(MarkdownBlocks.pasteMeaning("x ", selection: at(2), pasted: "TNG-1", mention: mention) == .mention(issueObject))
    #expect(MarkdownBlocks.pasteMeaning("", selection: at(0), pasted: "https://youtu.be/abc") == .embed("https://youtu.be/abc"))
    if case .table = MarkdownBlocks.pasteMeaning("", selection: at(0), pasted: "a\tb\nc\td") {} else { Issue.record("a grid outside code becomes a table") }
    #expect(MarkdownBlocks.pasteMeaning("plain", selection: at(5), pasted: "words") == .literal)
}

// MARK: Header-only tables

@Test func headerOnlyTableOwnsItsDelimiter() throws {
    let text = "| a | b |\n| --- | --- |"
    let t = try #require(MarkdownBlocks.tables(in: text).first)
    // Before: the range ended at the header line, so tidying added a second delimiter.
    #expect(NSMaxRange(t.range) == (text as NSString).length)
    #expect(MarkdownBlocks.tidyTables(text) == "| a   | b   |\n| --- | --- |")
    let e = try #require(MarkdownBlocks.exitTable(text, caret: 2))
    #expect(e.text == "| a   | b   |\n| --- | --- |\n\n")
    let next = try #require(MarkdownBlocks.nextCell(text, selection: at(2), backward: false))
    #expect(next.text.components(separatedBy: "\n").filter { $0.contains("---") }.count == 1)
    #expect(MarkdownBlocks.editTable(text, selection: at(14), .deleteRow) == nil, "the delimiter maps to the header, which stays")
    #expect(MarkdownBlocks.editTable(text, selection: at(14), .rowBelow)?.text == "| a   | b   |\n| --- | --- |\n|     |     |")
}

// MARK: Return keys (⌘↩ precedence, PREF-05)

@Test func commandReturnSubmitsWhereverThereIsSomethingToSubmit() {
    let k = EditorKeys.returnAction
    // Comments, replies and composers: ⌘↩ posts, whatever block the caret is in.
    #expect(k(true, false, false, true, false, true) == .submit)
    #expect(k(true, false, true, false, false, true) == .submit, "even with a menu open")
    // Descriptions and pages (nothing to submit): ⌘↩ keeps its block meaning.
    #expect(k(true, false, false, false, false, false) == .blockCommand)
    // Return.
    #expect(k(false, false, true, true, true, true) == .pickMenuItem)
    #expect(k(false, false, false, true, true, true) == .submit, "Enter posts comments when chosen")
    #expect(k(false, true, false, true, true, true) == .newline, "Shift-Return is a new line")
    #expect(k(false, false, false, true, false, true) == .newline, "⌘↩ chosen: Return is a new line")
    #expect(k(false, false, false, false, true, true) == .newline, "only comment boxes post on Enter")
}

// MARK: Link previews (EDIT-17)

private final class FetchCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var n = 0
    var count: Int { lock.withLock { n } }
    func load(_ url: URL) async throws -> Data {
        lock.withLock { n += 1 }
        return Data("<html><head><title>Launch demo [v2]</title></head></html>".utf8)
    }
}

@Test func showingPreviewsNeverFetchesTitles() async throws {
    let counter = FetchCounter()
    let text = "Intro\nhttps://youtu.be/abc\n[Roadmap](https://www.figma.com/file/k/Roadmap)\n[https://github.com/o/r](https://github.com/o/r)"
    let embeds = MarkdownBlocks.linkEmbeds(in: text)
    #expect(embeds.map(\.provider) == [.youtube, .figma], "a [url](url) line is a plain link")
    #expect(embeds.map(\.title) == [nil, "Roadmap"])
    // Displaying them uses what the Markdown holds; nothing is loaded.
    #expect(embeds.map(LinkPreview.displayTitle) == ["YouTube video", "Roadmap"])
    #expect(counter.count == 0)
    // The author's "Show a preview" fetches once and stores the title as the link text.
    let title = try #require(await LinkPreview.fetchTitle("https://youtu.be/abc", load: counter.load))
    #expect(counter.count == 1)
    let e = try #require(LinkPreview.applyTitle(text, url: "https://youtu.be/abc", near: 6, title: title, selection: at(3)))
    #expect(e.text.contains("\n[Launch demo \\[v2\\]](https://youtu.be/abc)\n"))
    #expect(e.selection == at(3), "the caret stays where it was")
    #expect(MarkdownBlocks.linkEmbeds(in: e.text).first?.title == "Launch demo [v2]")
    #expect(LinkPreview.applyTitle(e.text, url: "https://youtu.be/abc", near: 6, title: "Again", selection: at(0)) == nil, "already titled")
    // "Show as a plain link" on a titled preview keeps only the address.
    let line = try #require(MarkdownBlocks.linkEmbeds(in: e.text).first).line
    #expect(MarkdownBlocks.keepAsLink(e.text, range: line).text.contains("\n[https://youtu.be/abc](https://youtu.be/abc)\n"))
}

// MARK: Callouts in a row

@Test func blankLinesBetweenCalloutsInARowCollapse() {
    let text = "> [!NOTE]\n> One\n\n> [!TIP]\n> Two\n\nText\n\n> [!WARNING]\n> Three"
    let gaps = MarkdownBlocks.calloutGaps(in: text)
    let ns = text as NSString
    #expect(gaps.blankLines == [NSRange(location: 16, length: 0)])
    #expect(gaps.following == [ns.range(of: "> [!TIP]").location], "the third callout follows text, not a callout")
    let meta = "> [!NOTE]\n> One\n\n<!-- callout color=green -->\n> [!TIP]\n> Two"
    #expect(MarkdownBlocks.calloutGaps(in: meta).following == [(meta as NSString).range(of: "<!--").location])
}

// MARK: Page references show as chips (@page)

@Test func pageReferencesHideTheirAddress() throws {
    let text = "See [Launch plan](tangent://document/d1) with [@Maya](tangent://user/me). `[x](tangent://document/d2)`"
    let ns = text as NSString
    let chips = MarkdownBlocks.chipLinks(in: text)
    #expect(chips.map(\.kind) == [.page, .person], "not inside inline code")
    let page = try #require(chips.first)
    #expect(ns.substring(with: page.label) == "Launch plan")
    #expect(page.hidden.map { ns.substring(with: $0) } == ["[", "](tangent://document/d1)"])
    #expect(page.url == Workspace.documentLink("d1"))
}

// MARK: Default home after signing in again (PREF-01)

@Test func signingOutLandsOnTheDefaultHomeAgain() {
    var l = HomeLanding()
    let signedOutAtLaunch = l.shouldLand(signedIn: false)
    let afterLaunch = l.shouldLand(signedIn: true)
    let later = l.shouldLand(signedIn: true)
    l.signedOut()
    let again = l.shouldLand(signedIn: true)
    #expect(!signedOutAtLaunch)
    #expect(afterLaunch, "after launch")
    #expect(!later, "not on later updates")
    #expect(again, "after signing in again")
}

// MARK: Emoticons only for what was just typed (PREF-04)

@Test func emoticonsConvertOnlyWhenTheSpaceWasJustTyped() {
    #expect(Emoticons.convert("Hi :) ", caret: 6, typed: " ")?.text == "Hi 🙂 ")
    #expect(Emoticons.convert("Hi :),", caret: 6, typed: ",")?.text == "Hi 🙂,", "punctuation ends a smiley")
    // Deleting back to ":) " or undoing the conversion: nothing typed, nothing converted.
    #expect(Emoticons.convert("Hi :) ", caret: 6, typed: nil) == nil)
    #expect(Emoticons.convert("Hi :) ", caret: 6, typed: "") == nil)
    #expect(Emoticons.convert("Hi :) x", caret: 6, typed: "x") == nil)
    #expect(Emoticons.convert("8))", caret: 3, typed: ")") == nil, "a bracket is part of smileys, not an end")
}

// MARK: Theme strings (PREF-09)

@Test func themeStringsNeedExactlySixHexDigits() {
    // Before: UInt32(_:radix:) took "+aaaaa" as a colour; the server refuses it.
    #expect(CustomTheme(string: "tangent-theme:1:light:+aaaaa:2f7dd3:60") == nil)
    #expect(CustomTheme(string: "tangent-theme:1:light:faf7f2:+f7dd3:60") == nil)
    #expect(CustomTheme(string: "tangent-theme:1:light:faf7f2:2f7dd３:60") == nil, "ASCII digits only")
    #expect(CustomTheme(string: "tangent-theme:1:light:FAF7F2:2f7dd3:60") != nil)
}

// MARK: Initials by name (PREF-02)

@MainActor
@Test func initialsComeFromTheNameWhenPeopleShowByHandle() throws {
    let ws = try fixture()
    ws.updateSettings(["name_display": "handle"])
    #expect(ws.users["u2"]?.name == "jonas")
    // Before: initials came from the handle ("J").
    #expect(ws.users["u2"]?.initials == "JW")
}

// MARK: Display settings apply in place (PREF-06..11)

@Test func onlyTheFontSizeRebuildsTheWindow() {
    let base = UserSettings.defaults(userId: "me")
    var themed = base
    themed.theme = "midnight"
    themed.customTheme = "tangent-theme:1:dark:101014:7c86e3:30"
    themed.underlineLinks.toggle()
    themed.spellCheck.toggle()
    #expect(themed.rebuildKey == base.rebuildKey, "theme, link and spell-check changes keep the views")
    #expect(themed.themeKey != base.themeKey && themed.editorKey != base.editorKey)
    var bigger = base
    bigger.fontSize = UserSettings.FontSize.allCases.first { $0 != base.fontSize }!
    #expect(bigger.rebuildKey != base.rebuildKey)
}

// MARK: Project and initiative views

@MainActor
@Test func allProjectsOpensWithTheDefaultDisplay() throws {
    let ws = try fixture()
    let roadmap = ProjectViewDisplay(grouping: "lead", layout: "timeline", ordering: "priority", reverse: true, completed: "pastMonth", timelineZoom: "quarter")
    let id = ws.createProjectView(name: "Roadmap", filter: ProjectFilter(), display: roadmap)
    #expect(ProjectViewDisplay.forTab(id, in: ws) == roadmap)
    #expect(ProjectViewDisplay.forTab(nil, in: ws) == ProjectViewDisplay(), "All projects: the defaults, not Roadmap's")
}

@MainActor
@Test func initiativeViewsSaveDisplayChanges() throws {
    let ws = try fixture()
    let id = ws.createInitiativeView(name: "Current", filter: InitiativeFilter(), display: ProjectViewDisplay(grouping: "none", layout: "list"))
    let same = ProjectViewDisplay(grouping: "none", layout: "list", ordering: "manual", reverse: false)
    #expect(!ws.initiativeViewDisplayChanged(id, same), "missing keys are their defaults")
    let changed = ProjectViewDisplay(grouping: "lead", layout: "list", ordering: "priority", reverse: true)
    #expect(ws.initiativeViewDisplayChanged(id, changed))
    ws.saveViewDisplay(id, changed)
    #expect(!ws.initiativeViewDisplayChanged(id, changed))
    let saved = try #require(ViewJSON.decode(ProjectViewDisplay.self, ws.views[id]!.displayJSON))
    #expect(saved.grouping == "lead" && saved.ordering == "priority" && saved.reverse == true)
}

@Test func timelineLabelsPinToTheVisibleEdge() {
    // A bar from x 100, 300 wide, scrolled so the view starts at x 250.
    let p = TimelineScale.labelPlacement(barX: 100, barWidth: 300, visibleMinX: 250, labelWidth: 120)
    #expect(p.shift == 150 && p.overflow == 0, "before: shift was capped at width - 120 = 180… then 30 px of the label sat off-screen when scrolled further")
    let late = TimelineScale.labelPlacement(barX: 100, barWidth: 300, visibleMinX: 350, labelWidth: 120)
    #expect(late.shift == 250 && late.overflow == 70, "the label reaches past the bar's end instead of starting off-screen")
    #expect(TimelineScale.labelPlacement(barX: 400, barWidth: 300, visibleMinX: 250, labelWidth: 120).shift == 0, "a bar in view keeps its label at its start")
    #expect(TimelineScale.labelPlacement(barX: 0, barWidth: 100, visibleMinX: 250, labelWidth: 120).shift == 0, "a bar scrolled out of view")
}

@Test func todayBadgeNeverCoversAHeaderLabel() {
    let label = (x: 103.0, width: 24.0)  // "Dec" at a tick at x 100
    let x = TimelineScale.todayBadgeX(todayX: 110, badgeWidth: 40, labels: [label])
    #expect(x + 40 <= label.x - 3 || x >= label.x + label.width + 3, "before: the badge sat at 110 - 18 = 92, over the label")
    #expect(abs(x + 20 - 110) <= 50, "and stays beside the today line")
    #expect(TimelineScale.todayBadgeX(todayX: 400, badgeWidth: 40, labels: [label]) == 380, "centred when nothing is in the way")
}

// MARK: Pull request chips and filters

@MainActor
@Test func suggestedAndDismissedPullRequestsDontCount() throws {
    let ws = try fixture()
    // Before: every pull_request attachment counted.
    #expect(ws.attachmentCounts("i1").pullRequests == 0, "a suggestion")
    #expect(ws.attachmentCounts("i3").pullRequests == 0, "a dismissed suggestion")
    #expect(ws.attachmentCounts("i2").pullRequests == 1 && ws.attachmentCounts("i2").links == 1)
    let hasPR = ws.issues.values.filter { ViewFilter(conditions: [FilterCondition(.link, .in, ["pull_request"])]).matches($0, in: ws) }.map(\.id)
    #expect(hasPR == ["i2"])
    ws.acceptSuggestion("a1")
    #expect(ws.attachmentCounts("i1").pullRequests == 1, "an accepted suggestion is linked")
}

// MARK: Branch rule patterns the server can run

@Test func branchRulesRejectWhatTheServersRegexRejects() {
    // Before: ICU accepted these and the Mac let them be added; Rust's regex crate refuses them.
    for p in ["release/(?!old).*", "(?=main)main", "(?<=x)y", "(?<!x)y", "(a)\\1", "(?<n>a)\\k<n>", "(?>a)", "a++", "a?+", "a{2}+", "main\\Z", "\\Qa.b\\E"] {
        #expect(!PRBranchRule(pattern: p).isValid, "\(p)")
    }
    for p in ["release/.*", "staging", "feat-[0-9]+", "a+?", "(?:a|b)", "[(?=]x", "(?<name>v)[0-9]", "\\d+\\.x", "a\\+\\+"] {
        #expect(PRBranchRule(pattern: p).isValid, "\(p)")
    }
    #expect(PRBranchRule(pattern: "(?!x)").problem == "The server doesn't support lookarounds.")
    #expect(PRBranchRule(pattern: "(").problem == "Not a valid regular expression.")
}
