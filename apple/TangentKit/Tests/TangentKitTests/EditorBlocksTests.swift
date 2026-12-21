import Foundation
import Testing
@testable import TangentKit

/// Editor blocks (MarkdownBlocks.swift, Mermaid.swift, Workspace+EditorBlocks.swift).

private func caret(_ s: String) -> (String, Int) {
    let r = (s as NSString).range(of: "|")
    return ((s as NSString).replacingCharacters(in: r, with: ""), r.location)
}

private func render(_ e: MarkdownEdit) -> String {
    let ns = e.text as NSString
    if e.selection.length == 0 { return ns.replacingCharacters(in: e.selection, with: "‸") }
    return ns.replacingCharacters(in: e.selection, with: "[" + ns.substring(with: e.selection) + "]")
}

private let utc: Calendar = { var c = Calendar(identifier: .gregorian); c.timeZone = TimeZone(identifier: "UTC")!; return c }()

@Test func importedIssueReferencesPreserveSourceRanges() throws {
    let url = "https://linear.app/demo/issue/APP-42/compact-layout"
    let tag = #"<issue id="742e378b-4464-41b4-bdd3-2d5990208149" label="APP-42" href="\#(url)" />"#
    let text = "📎 \(tag) and [Notes](tangent://document/doc) (\(tag))."
    let ns = text as NSString
    let chips = MarkdownBlocks.chipLinks(in: text)
    #expect(chips.map(\.kind) == [.issue, .page, .issue])
    for chip in chips where chip.kind == .issue {
        #expect(ns.substring(with: chip.range) == tag)
        #expect(chip.url == url)
        #expect(ns.substring(with: chip.label) == "APP-42")
        let visible = NSMutableString(string: text)
        for range in chip.hidden.reversed() { visible.deleteCharacters(in: range) }
        #expect(visible.substring(with: NSRange(location: chip.range.location, length: chip.label.length)) == "APP-42")
    }
    #expect(MarkdownBlocks.mentionChips(in: text).map(\.kind) == [.page])
    let literals = [
        "`\(tag)`", "```xml\n\(tag)\n```",
        tag.replacingOccurrences(of: "linear.app/", with: "linear.app.example/"),
        tag.replacingOccurrences(of: "/APP-42/", with: "/APP-43/"),
        tag.replacingOccurrences(of: " />", with: ""),
    ]
    for literal in literals { #expect(MarkdownBlocks.chipLinks(in: literal).isEmpty) }
}

// MARK: EDIT-07 checklists

@Test func checklistShortcutConvertsLinesAndTogglesWithCascade() {
    // ⌘⇧9 turns the selected lines into checklist items, and back.
    let on = MarkdownBlocks.toggleChecklistLines("Buy milk\n- eggs\n  bread", selection: NSRange(location: 2, length: 18))
    #expect(on.text == "- [ ] Buy milk\n- [ ] eggs\n  - [ ] bread")
    #expect(MarkdownBlocks.toggleChecklistLines(on.text, selection: NSRange(location: 0, length: (on.text as NSString).length)).text == "Buy milk\neggs\n  bread")
    let one = MarkdownBlocks.toggleChecklistLines("task", selection: NSRange(location: 4, length: 0))
    #expect(render(one) == "- [ ] task‸")
    // ⌘↩ ticks the item; with cascade its nested items follow, siblings do not.
    let list = "- [ ] Release\n  - [ ] Notes\n  - [x] Build\n    - [ ] Sign\n- [ ] Other"
    #expect(MarkdownBlocks.toggleChecklist(list, at: 3, cascade: true) == "- [x] Release\n  - [x] Notes\n  - [x] Build\n    - [x] Sign\n- [ ] Other")
    #expect(MarkdownBlocks.toggleChecklist(list, at: 3, cascade: false) == "- [x] Release\n  - [ ] Notes\n  - [x] Build\n    - [ ] Sign\n- [ ] Other")
    #expect(MarkdownBlocks.toggleChecklist("- [x] a\n  - [x] b", at: 1, cascade: true) == "- [ ] a\n  - [ ] b", "unticking cascades too")
    #expect(MarkdownBlocks.toggleChecklist("plain", at: 1, cascade: true) == nil)
}

// MARK: EDIT-10 collapsible sections

@Test func collapsibleSectionsParseInsertAndToggle() {
    let (t, c) = caret("Intro\n|")
    let e = MarkdownBlocks.apply(.toggle, t, caret: c)
    #expect(render(e) == "Intro\n<details open><summary>[Details]</summary>\n\n\n\n</details>")
    let typed = (e.text as NSString).replacingCharacters(in: e.selection, with: "Logs")
        .replacingOccurrences(of: "</summary>\n\n", with: "</summary>\n\nStack trace here")
    let found = MarkdownBlocks.toggles(in: typed)
    #expect(found.count == 1)
    let s = found[0]
    #expect(s.isOpen)
    #expect((typed as NSString).substring(with: s.title) == "Logs")
    #expect((typed as NSString).substring(with: s.body).contains("Stack trace here"))
    #expect(s.close != nil)
    // A click on the title line closes it (GitHub keeps the state: no `open`), and opens it again.
    let closed = MarkdownBlocks.setToggle(typed, at: s.head.location + 3)!
    #expect(closed.hasPrefix("Intro\n<details><summary>Logs</summary>"))
    #expect(MarkdownBlocks.toggles(in: closed)[0].isOpen == false)
    #expect(MarkdownBlocks.setToggle(closed, at: 8)!.hasPrefix("Intro\n<details open><summary>"))
    // Inside code it is only text.
    #expect(MarkdownBlocks.toggles(in: "```\n<details><summary>x</summary>\n```").isEmpty)
}

// MARK: EDIT-11 code blocks

@Test func codeBlocksExitByShortcutAndDoubleReturn() {
    // ⌘↩ inside a block: a fresh line after the closing fence.
    let (t, c) = caret("```swift\nlet a = 1|\n```")
    #expect(render(MarkdownBlocks.exitCodeBlock(t, caret: c)!) == "```swift\nlet a = 1\n```\n‸")
    // A following empty line is reused; an unclosed block is closed first.
    let (t2, c2) = caret("```\nx|\n```\n\nafter")
    #expect(render(MarkdownBlocks.exitCodeBlock(t2, caret: c2)!) == "```\nx\n```\n‸\nafter")
    let (t3, c3) = caret("```\nopen|")
    #expect(render(MarkdownBlocks.exitCodeBlock(t3, caret: c3)!) == "```\nopen\n```\n‸")
    #expect(MarkdownBlocks.exitCodeBlock("plain", caret: 2) == nil)
    // Return inside code keeps indentation and never continues a list marker.
    let (t4, c4) = caret("```\n  - item|\n```")
    #expect(render(MarkdownEditing.newline(t4, caret: c4)!) == "```\n  - item\n  ‸\n```")
    // Return on the second empty last line leaves the block.
    let (t5, c5) = caret("```\ncode\n\n|\n```")
    #expect(render(MarkdownEditing.newline(t5, caret: c5)!) == "```\ncode\n```\n‸")
}

// MARK: EDIT-12 Mermaid

@Test func mermaidFlowchartsAndSequencesParseAndLayOut() {
    let src = "flowchart LR\n  A[Open issue] -->|triage| B{Accepted?}\n  B -- yes --> C(Start work)\n  B -.-> D((Close))\n  C ==> E\n  %% comment\n  classDef x fill:#fff"
    guard case .flowchart(let f) = Mermaid.parse(src) else { Issue.record("not a flowchart"); return }
    #expect(f.direction == .right)
    #expect(f.nodes.map(\.id) == ["A", "B", "C", "D", "E"])
    #expect(f.nodes.map(\.shape) == [.rect, .diamond, .round, .circle, .rect])
    #expect(f.nodes[1].label == "Accepted?")
    #expect(f.edges.map { "\($0.from)>\($0.to):\($0.label ?? "")" } == ["A>B:triage", "B>C:yes", "B>D:", "C>E:"])
    #expect(f.edges[2].dashed && f.edges[3].thick)
    let layout = Mermaid.layout(.flowchart(f)) { CGSize(width: CGFloat($0.count) * 7, height: 16) }
    let x = Dictionary(uniqueKeysWithValues: layout.boxes.map { ($0.label, $0.rect) })
    // Left to right: every edge goes rightwards; A is first, E last.
    #expect(x["Open issue"]!.maxX < x["Accepted?"]!.minX)
    #expect(x["Accepted?"]!.maxX < x["Start work"]!.minX)
    #expect(x["Start work"]!.maxX < x["E"]!.minX)
    #expect(layout.lines.count == 4)
    #expect(layout.size.width > layout.size.height)
    // A cycle still lays out.
    guard case .flowchart(let cyc) = Mermaid.parse("graph TD\nA-->B\nB-->A") else { return }
    #expect(Mermaid.layout(.flowchart(cyc)) { _ in CGSize(width: 10, height: 10) }.boxes.count == 2)
    // Sequence diagrams.
    let seq = Mermaid.parse("sequenceDiagram\n  participant A as App\n  A->>Server: sync ops\n  Server-->>A: ack\n  Note over A,Server: WebSocket")
    guard case .sequence(let s) = seq else { Issue.record("not a sequence"); return }
    #expect(s.participants.map(\.label) == ["App", "Server"])
    #expect(s.messages.count == 3 && s.messages[1].dashed && s.messages[2].isNote)
    #expect(Mermaid.layout(seq) { CGSize(width: CGFloat($0.count) * 7, height: 16) }.lines.count == 4)
    #expect(Mermaid.parse("pie title Pets\n\"Dogs\": 3") == .unsupported("pie"))
    // The slash menu inserts a sample block.
    #expect(MarkdownEditing.blocks(matching: "merm") == [.mermaid])
    #expect(MarkdownEditing.blocks(matching: "da").first == .date, "a title start beats letters in order")
    #expect(MarkdownEditing.blocks(matching: "tab").first == .table)
    #expect(MarkdownBlocks.apply(.mermaid, "", caret: 0).text == "```mermaid\nflowchart TD\n  A[Start] --> B[Done]\n```")
}

// MARK: EDIT-13 / 24 / 25 tables

@Test func tablesInsertGrowAnywhereAndTidy() {
    let ins = MarkdownBlocks.apply(.table, "Notes\n", caret: 6)
    #expect(ins.text == "Notes\n| Column 1 | Column 2 | Column 3 |\n| -------- | -------- | -------- |\n|          |          |          |\n|          |          |          |")
    #expect((ins.text as NSString).substring(with: ins.selection) == "Column 1")
    let md = "| Name | Qty |\n| --- | ---: |\n| Pear | 10 |\n| Fig | 2 |"
    let t = MarkdownBlocks.tables(in: md)
    #expect(t.count == 1 && t[0].rows == [["Name", "Qty"], ["Pear", "10"], ["Fig", "2"]])
    #expect(t[0].aligns == [.none, .right])
    let figCell = (md as NSString).range(of: "Fig")
    // A row above the caret's row, a column to its right; the caret lands in the new cell.
    let above = MarkdownBlocks.editTable(md, selection: figCell, .rowAbove)!
    #expect(MarkdownBlocks.tables(in: above.text)[0].rows == [["Name", "Qty"], ["Pear", "10"], ["", ""], ["Fig", "2"]])
    #expect(MarkdownBlocks.table(in: above.text, at: above.selection.location)!.row == 2)
    let right = MarkdownBlocks.editTable(md, selection: figCell, .columnRight)!
    #expect(MarkdownBlocks.tables(in: right.text)[0].rows == [["Name", "Column 3", "Qty"], ["Pear", "", "10"], ["Fig", "", "2"]])
    #expect(right.text.hasPrefix("| Name | Column 3 | Qty |\n| ---- | -------- | --: |"), "padded, alignment kept")
    #expect(MarkdownBlocks.tables(in: MarkdownBlocks.editTable(md, selection: figCell, .deleteRow)!.text)[0].rows.count == 2)
    #expect(MarkdownBlocks.tables(in: MarkdownBlocks.editTable(md, selection: figCell, .deleteColumn)!.text)[0].rows == [["Qty"], ["10"], ["2"]])
    #expect(MarkdownBlocks.editTable(md, selection: NSRange(location: 2, length: 0), .deleteRow) == nil, "the header stays")
    // Tab walks the cells and adds a row after the last one.
    let lastCell = (md as NSString).range(of: "2")
    let tab = MarkdownBlocks.nextCell(md, selection: lastCell, backward: false)!
    #expect(MarkdownBlocks.tables(in: tab.text)[0].rows.count == 4)
    #expect(MarkdownBlocks.table(in: tab.text, at: tab.selection.location)! .row == 3)
    let back = MarkdownBlocks.nextCell(md, selection: figCell, backward: true)!
    #expect((back.text as NSString).substring(with: back.selection) == "10")
    // Return moves down a row in the same column.
    let rt = "| a | b |\n| - | - |\n| 1 | 2 |"
    let down = MarkdownEditing.newline(rt, caret: (rt as NSString).length - 2)!
    #expect(MarkdownBlocks.table(in: down.text, at: down.selection.location)!.row == 2)
    #expect(MarkdownBlocks.table(in: down.text, at: down.selection.location)!.col == 1)
}

@Test func tablesTidyWhenEditingEnds() {
    let typed = "Intro\n| Owner | Points |\n| ----- | ------ |\n| Jonas | 13       |\n| Maya with a long name | 8 |\nAfter"
    #expect(MarkdownBlocks.tidyTables(typed) == "Intro\n| Owner                 | Points |\n| --------------------- | ------ |\n| Jonas                 | 13     |\n| Maya with a long name | 8      |\nAfter")
    #expect(MarkdownBlocks.tidyTables("no tables") == "no tables")
}

@Test func spreadsheetPasteBecomesATable() {
    let tsv = "Owner\tStatus\tDays\nMaya\tDone\t3\nJonas\tIn progress\t12\n"
    #expect(MarkdownBlocks.tableFromTSV(tsv) == "| Owner | Status      | Days |\n| ----- | ----------- | ---- |\n| Maya  | Done        | 3    |\n| Jonas | In progress | 12   |")
    #expect(MarkdownBlocks.tableFromTSV("no tabs here\nat all") == nil)
    let e = MarkdownBlocks.pasteTSV("Before text", selection: NSRange(location: 11, length: 0), pasted: tsv)!
    #expect(e.text.hasPrefix("Before text\n| Owner |"))
    #expect((e.text as NSString).substring(with: e.selection) == "Maya")
    #expect(MarkdownBlocks.tableFromTSV("a|b\tc\nd\te") == "| a\\|b | c   |\n| ---- | --- |\n| d    | e   |", "pipes are escaped")
}

@Test func tablesSortByAnyColumnAndPickScatteredCells() {
    let md = "| Task | Points |\n| --- | --- |\n| b | 10 |\n| a | 9 |\n| c | |\n| d | 100 |"
    let pts = (md as NSString).range(of: "Points")
    let asc = MarkdownBlocks.editTable(md, selection: pts, .sort(column: nil, ascending: true))!
    #expect(MarkdownBlocks.tables(in: asc.text)[0].rows.map { $0[0] } == ["Task", "a", "b", "d", "c"], "numbers as numbers, empty last")
    let desc = MarkdownBlocks.editTable(md, selection: pts, .sort(column: 0, ascending: false))!
    #expect(MarkdownBlocks.tables(in: desc.text)[0].rows.map { $0[0] } == ["Task", "d", "c", "b", "a"])
    // ⌘-click picks cells; one bold applies to all of them.
    let tidy = MarkdownBlocks.tableMarkdown([["A", "B"], ["one", "two"], ["three", "four"]], aligns: [])
    let c1 = MarkdownBlocks.cellRange(tidy, at: (tidy as NSString).range(of: "one").location + 1)!
    let c2 = MarkdownBlocks.cellRange(tidy, at: (tidy as NSString).range(of: "four").location)!
    #expect((tidy as NSString).substring(with: c1) == "one" && (tidy as NSString).substring(with: c2) == "four")
    let bold = MarkdownBlocks.toggleWrap(tidy, selections: [c1, c2], open: "**", close: "**")
    #expect(MarkdownBlocks.tables(in: bold.text)[0].rows == [["A", "B"], ["**one**", "two"], ["three", "**four**"]])
    #expect(bold.selections.map { (bold.text as NSString).substring(with: $0) } == ["one", "four"])
}

// MARK: EDIT-14 dates

@Test func datesFromAtQueriesAndSlash() {
    let now = utc.date(from: DateComponents(year: 2026, month: 12, day: 8, hour: 12))!
    #expect(MarkdownBlocks.dates(matching: "tomorrow", now: now, calendar: utc).map { MarkdownBlocks.dateLink($0, calendar: utc) } == ["[Dec 9, 2026](tangent://date/2026-12-09)"])
    #expect(MarkdownBlocks.dates(matching: "2026-01-15", now: now, calendar: utc).count == 1, "past ISO days work too")
    #expect(MarkdownBlocks.dates(matching: "tod", now: now, calendar: utc).count == 1)
    #expect(MarkdownBlocks.dates(matching: "maya", now: now, calendar: utc).isEmpty)
    let q = MarkdownEditing.mentionQuery("Due @dec 24", caret: 11)!
    let e = MarkdownBlocks.insertDate("Due @dec 24", range: q.range, date: MarkdownBlocks.dates(matching: q.query, now: now, calendar: utc)[0], calendar: utc)
    #expect(render(e) == "Due [Dec 24, 2026](tangent://date/2026-12-24) ‸")
    #expect(MarkdownBlocks.apply(.date, "On ", caret: 3, now: now, calendar: utc).text == "On [Dec 8, 2026](tangent://date/2026-12-08) ")
}

// MARK: EDIT-17 link embeds

@Test func supportedLinksEmbedOrStayPlain() {
    #expect(MarkdownBlocks.EmbedProvider.of("https://www.youtube.com/watch?v=abc") == .youtube)
    #expect(MarkdownBlocks.EmbedProvider.of("https://www.figma.com/design/KEY/Board") == .figma)
    #expect(MarkdownBlocks.EmbedProvider.of("https://example.com/page") == nil)
    // Pasted mid-sentence: the address moves to its own line as a preview.
    let p = MarkdownBlocks.pasteURL("See ", selection: NSRange(location: 4, length: 0), url: "https://loom.com/share/x1")
    #expect(p.edit.text == "See \nhttps://loom.com/share/x1")
    #expect((p.edit.text as NSString).substring(with: p.range) == "https://loom.com/share/x1")
    #expect(MarkdownBlocks.linkEmbeds(in: p.edit.text).map(\.provider) == [.loom])
    // "Keep as link" makes it a plain link, which is not a preview; and back again.
    let plain = MarkdownBlocks.keepAsLink(p.edit.text, range: p.range)
    #expect(plain.text == "See \n[https://loom.com/share/x1](https://loom.com/share/x1)")
    #expect(MarkdownBlocks.linkEmbeds(in: plain.text).isEmpty)
    #expect(MarkdownBlocks.makeEmbed(plain.text, at: 8)?.text == p.edit.text)
    // Unsupported addresses paste in place.
    #expect(MarkdownBlocks.pasteURL("See ", selection: NSRange(location: 4, length: 0), url: "https://example.com").edit.text == "See https://example.com")
    #expect(MarkdownBlocks.linkEmbeds(in: "```\nhttps://youtu.be/x\n```").isEmpty)
}

// MARK: EDIT-22 callouts

@Test func calloutsUseGitHubAlertsWithAnyColourAndIcon() {
    let ins = MarkdownBlocks.apply(.callout, "", caret: 0)
    #expect(render(ins) == "> [!NOTE]\n> ‸")
    let md = "Intro\n> [!WARNING]\n> Deploys freeze on Friday\n> after 3pm\nAfter"
    let c = MarkdownBlocks.callouts(in: md)
    #expect(c.count == 1 && c[0].kind == .warning && c[0].color == "yellow" && c[0].icon == "⚠️" && c[0].body.count == 2)
    // Any colour and icon: the alert kind follows the colour, the exact values go in a comment.
    let pink = MarkdownBlocks.styleCallout(md, at: 12, color: "pink", icon: "🚀")!
    #expect(pink == "Intro\n<!-- callout color=pink icon=🚀 -->\n> [!IMPORTANT]\n> Deploys freeze on Friday\n> after 3pm\nAfter")
    let back = MarkdownBlocks.callouts(in: pink)[0]
    #expect(back.color == "pink" && back.icon == "🚀" && back.kind == .important && back.meta != nil)
    // Back to a kind's defaults drops the comment.
    #expect(MarkdownBlocks.styleCallout(pink, at: 10, color: "green", icon: "💡") == "Intro\n> [!TIP]\n> Deploys freeze on Friday\n> after 3pm\nAfter")
    #expect(MarkdownBlocks.styleCallout(md, at: 12, color: "#ff8800")!.contains("<!-- callout color=#ff8800 icon=⚠️ -->\n> [!NOTE]"), "a custom colour keeps the icon")
}

// MARK: EDIT-27 video time codes

@Test func timeCodesSeekAndLinksStartAtAMoment() {
    let text = "![demo.mp4](/api/files/f1)\nAt 0:42 the sync stalls, again at 1:02:03. Not 10:30am or v1:2 or [x](a#t=3)."
    #expect(MarkdownBlocks.timeCodes(in: text).map(\.seconds) == [42, 3723])
    #expect(MarkdownBlocks.timeLink(url: "/api/files/f1", seconds: 62) == "[1:02](/api/files/f1#t=62)")
    #expect(MarkdownBlocks.startTime(of: "/api/files/f1#t=62") == 62)
    #expect(MarkdownBlocks.startTime(of: "https://youtu.be/x?t=1m5s") == 65)
    #expect(MarkdownBlocks.startTime(of: "/api/files/f1") == nil)
    #expect(MarkdownBlocks.withoutTime("/api/files/f1#t=62") == "/api/files/f1")
    #expect(MarkdownBlocks.timeLabel(3723) == "1:02:03")
}

// MARK: EDIT-02 highlight

@Test func highlightWrapsInMarkTags() {
    let h = MarkdownBlocks.highlight
    let e = MarkdownEditing.toggleWrap("ship it now", selection: NSRange(location: 5, length: 2), open: h.open, close: h.close)
    #expect(e.text == "ship <mark>it</mark> now")
    #expect(MarkdownEditing.toggleWrap(e.text, selection: e.selection, open: h.open, close: h.close).text == "ship it now")
}

// MARK: Workspace: object mentions (EDIT-20) and sub-issues from content (PROP-31)

@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "projects": [["id": "p1", "name": "Sync engine", "description": "", "sort_order": 1]],
        "labels": [["id": "l1", "team_id": "t1", "name": "Bug", "color": "#f00"]],
        "templates": [["id": "tp1", "name": "Bug report", "team_id": "t1", "body": "## Steps", "fields": ["priority": 2, "label_ids": ["l1"]], "sort_order": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 12, "title": "Login fails offline", "state_id": "s1", "priority": 3, "label_ids": [], "sort_order": 1,
             "description": "", "project_id": "p1", "assignee_id": "u1", "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-02T00:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 13, "title": "Sync badge", "state_id": "s1", "priority": 0, "label_ids": [], "sort_order": 2,
             "description": "", "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-01T00:00:00.000Z"],
        ],
        "attachments": [["id": "a1", "issue_id": "i1", "kind": "pull_request", "title": "Retry login offline", "url": "https://github.com/acme/app/pull/42",
                         "metadata": [:], "created_at": "2026-01-02T00:00:00.000Z"]],
    ], seq: 1)
    return ws
}

@Test @MainActor func objectMentionsOfferIssuesProjectsAndPullRequests() throws {
    let ws = try fixture()
    #expect(ws.mentionObjects(matching: "tng-12").first?.markdown == "[TNG-12 Login fails offline](tangent://issue/TNG-12)")
    // A project name start ranks with an identifier start, above an issue title start.
    #expect(ws.mentionObjects(matching: "sync").map(\.kind) == [.project, .issue])
    #expect(ws.mentionObjects(matching: "sync").first?.url == "tangent://project/p1")
    let pr = ws.mentionObjects(matching: "retry").first
    #expect(pr?.kind == .pullRequest && pr?.markdown == "[#42 Retry login offline](https://github.com/acme/app/pull/42)")
    #expect(ws.mentionObjects(matching: "#42").first?.kind == .pullRequest)
    // A pasted key or issue address links the issue; an unknown key stays text.
    #expect(ws.pastedMention("TNG-13")?.label == "TNG-13 Sync badge")
    #expect(ws.pastedMention("https://tangent.example/issue/tng-12/login")?.url == "tangent://issue/TNG-12")
    #expect(ws.pastedMention("TNG-99") == nil)
    let q = MarkdownEditing.mentionQuery("See @tng", caret: 8)!
    #expect(MarkdownBlocks.insertMention("See @tng", range: q.range, ws.mentionObjects(matching: q.query)[0]).text.hasPrefix("See [TNG-"))
}

@Test @MainActor func subIssuesFromSelectedListWithOptionalTemplate() throws {
    let ws = try fixture()
    let desc = "Plan:\n- [ ] Retry with backoff\n- Show offline banner\n\n1. Log the failure\nTrailing"
    let sel = (desc as NSString).range(of: "- [ ] Retry with backoff\n- Show offline banner\n\n1. Log the failure")
    let items = MarkdownBlocks.contentItems(desc, selection: sel)
    #expect(items.map(\.title) == ["Retry with backoff", "Show offline banner", "Log the failure"])
    // Titles are plain words: inline styling and link syntax go.
    #expect(MarkdownBlocks.contentItems("- <mark>Offline</mark> **badge** on `avatars` per [spec](https://x.y)").map(\.title) == ["Offline badge on avatars per spec"])
    let out = ws.subIssues(from: desc, selection: sel, parent: "i1")
    #expect(out.ids.count == 3)
    let kids = ws.subIssues(of: "i1")
    #expect(kids.map(\.title) == ["Retry with backoff", "Show offline banner", "Log the failure"], "in list order")
    #expect(kids.allSatisfy { $0.priority.rawValue == 3 && $0.projectId == "p1" && $0.assigneeId == "u1" }, "inherited from the parent")
    // The list now mentions the new issues, markers kept.
    let k = kids.map { ws.identifier($0) }
    #expect(out.text == "Plan:\n- [ ] [\(k[0]) Retry with backoff](tangent://issue/\(k[0]))\n- [\(k[1]) Show offline banner](tangent://issue/\(k[1]))\n\n1. [\(k[2]) Log the failure](tangent://issue/\(k[2]))\nTrailing")
    // Already-mentioned lines are not made twice; a template applies to each new child.
    #expect(MarkdownBlocks.contentItems(out.text, selection: nil).isEmpty, "the list is all mentions now")
    // A whole comment: its list items when it has a list, else every line.
    #expect(MarkdownBlocks.contentItems("Follow-ups from the call:\n- Measure resume time\n- [ ] Add a sync log export").map(\.title) == ["Measure resume time", "Add a sync log export"])
    #expect(MarkdownBlocks.contentItems("Measure resume time\nAdd a sync log export").map(\.title) == ["Measure resume time", "Add a sync log export"])
    let templated = ws.createSubIssues(parent: "i2", titles: ["Crash on save"], templateId: "tp1")
    let child = try #require(ws.issues[templated[0]])
    #expect(child.title == "Crash on save" && child.parentId == "i2" && child.priority.rawValue == 2 && child.labelIds == ["l1"] && child.description == "## Steps")
    #expect(child.templateId == "tp1")
}

@Test func leavingATableAndInsertingBlocksBesideIt() {
    let md = "| a | b |\n| --- | --- |\n| 1 | 2 |\n|   |   |"
    // Return in the empty last row removes it and leaves the table.
    let out = MarkdownEditing.newline(md, caret: (md as NSString).length - 2)!
    #expect(render(out) == "| a   | b   |\n| --- | --- |\n| 1   | 2   |\n\n‸")
    // ⌘↩ anywhere in it does the same without removing anything.
    #expect(render(MarkdownBlocks.exitTable("| a | b |\n| - | - |\n| 1 | 2 |\nnext", caret: 3)!) == "| a   | b   |\n| --- | --- |\n| 1   | 2   |\n\n‸\nnext")
    // A pasted table never lands inside another, nor glued under it.
    let pasted = MarkdownBlocks.pasteTSV(md, selection: NSRange(location: 5, length: 0), pasted: "x\ty\n1\t2")!
    #expect(MarkdownBlocks.tables(in: pasted.text).count == 2)
    #expect(pasted.text.hasPrefix("| a | b |\n| --- | --- |\n| 1 | 2 |\n|   |   |\n\n| x"), "\(pasted.text)")
}

@Test func returnInASectionTitleGoesIntoItsBody() {
    let e = MarkdownBlocks.apply(.toggle, "", caret: 0)
    let titled = (e.text as NSString).replacingCharacters(in: e.selection, with: "Timeline")
    let caretAt = (titled as NSString).range(of: "Timeline").location + 8
    let into = MarkdownEditing.newline(titled, caret: caretAt)!
    #expect(render(into) == "<details open><summary>Timeline</summary>\n\n‸\n\n</details>")
    // A closed one opens; one without body lines gets them.
    let closed = "<details><summary>Logs</summary>\n</details>"
    #expect(render(MarkdownEditing.newline(closed, caret: 22)!) == "<details open><summary>Logs</summary>\n\n‸\n</details>")
    // ⌘↩ leaves the section.
    #expect(render(MarkdownBlocks.exitToggle(into.text, caret: into.selection.location)!) == "<details open><summary>Timeline</summary>\n\n\n\n</details>\n‸")
}

@Test func stylingACalloutKeepsTheCaretOnItsText() {
    let text = "> [!NOTE]\n> Upgrade first"
    let e = MarkdownBlocks.styleCallout(text, selection: NSRange(location: (text as NSString).length, length: 0), color: "purple", icon: "🚀")!
    #expect(render(e) == "<!-- callout icon=🚀 -->\n> [!IMPORTANT]\n> Upgrade first‸")
    let again = MarkdownBlocks.styleCallout(e.text, selection: e.selection, color: "red")!
    #expect(render(again) == "<!-- callout icon=🚀 -->\n> [!CAUTION]\n> Upgrade first‸")
}

@Test func twoCalloutsInARowStaySeparate() {
    let first = "> [!NOTE]\n> One\n"
    let e = MarkdownBlocks.apply(.callout, first, caret: (first as NSString).length)
    #expect(e.text == "> [!NOTE]\n> One\n\n> [!NOTE]\n> ")
    #expect(MarkdownBlocks.callouts(in: e.text).map(\.body.count) == [1, 1])
    // Even written back to back, a new marker starts a new callout.
    #expect(MarkdownBlocks.callouts(in: "> [!TIP]\n> a\n> [!CAUTION]\n> b").map(\.kind) == [.tip, .caution])
}
