import Foundation
import Testing
@testable import TangentKit

private func caret(_ s: String) -> (String, Int) {
    let r = (s as NSString).range(of: "|")
    return ((s as NSString).replacingCharacters(in: r, with: ""), r.location)
}

private func render(_ e: MarkdownEdit) -> String {
    let ns = e.text as NSString
    if e.selection.length == 0 { return ns.replacingCharacters(in: e.selection, with: "|") }
    return ns.replacingCharacters(in: e.selection, with: "[" + ns.substring(with: e.selection) + "]")
}

@Test func returnContinuesAndEndsLists() {
    func nl(_ s: String) -> String? { let (t, c) = caret(s); return MarkdownEditing.newline(t, caret: c).map(render) }
    #expect(nl("- one|") == "- one\n- |")
    #expect(nl("  * nested|") == "  * nested\n  * |")
    #expect(nl("3. third|") == "3. third\n4. |")
    #expect(nl("- [x] done|") == "- [x] done\n- [ ] |", "a new checklist item starts unchecked")
    #expect(nl("> quoted|") == "> quoted\n> |")
    #expect(nl("intro\n- |") == "intro\n|", "return on an empty item ends the list")
    #expect(nl("plain text|") == nil)
}

@Test func tabIndentsListLines() {
    let e = MarkdownEditing.indent("- a\n- b\ntext", selection: NSRange(location: 2, length: 4), outdent: false)!
    #expect(e.text == "  - a\n  - b\ntext")
    #expect(MarkdownEditing.indent(e.text, selection: NSRange(location: 4, length: 0), outdent: true)?.text == "- a\n  - b\ntext")
    #expect(MarkdownEditing.indent("just text", selection: NSRange(location: 0, length: 0), outdent: false) == nil)
}

@Test func inlineStylesWrapAndUnwrap() {
    let bold = MarkdownEditing.toggleWrap("make this bold", selection: NSRange(location: 5, length: 4), marker: "**")
    #expect(render(bold) == "make **[this]** bold")
    let back = MarkdownEditing.toggleWrap(bold.text, selection: bold.selection, marker: "**")
    #expect(render(back) == "make [this] bold")
    #expect(render(MarkdownEditing.toggleWrap("ab", selection: NSRange(location: 1, length: 0), marker: "`")) == "a`|`b")
    #expect(render(MarkdownEditing.toggleWrap("x ~~gone~~ y", selection: NSRange(location: 2, length: 8), marker: "~~")) == "x [gone] y")
}

@Test func linksFromSelectionAndPaste() {
    let typed = MarkdownEditing.link("see docs here", selection: NSRange(location: 4, length: 4))
    #expect(render(typed) == "see [docs]([url]) here", "url is selected to type over")
    let pasted = MarkdownEditing.link("see docs here", selection: NSRange(location: 4, length: 4), url: "https://example.com")
    #expect(render(pasted) == "see [docs](https://example.com)| here")
    #expect(MarkdownEditing.isURL("https://example.com/a?b=1"))
    #expect(!MarkdownEditing.isURL("not a url"))
    #expect(!MarkdownEditing.isURL("file:///etc/passwd"))
}

@Test func slashMenuFindsQueryAndAppliesBlocks() {
    let (t, c) = caret("Notes\n/hea|")
    let slash = MarkdownEditing.slashQuery(t, caret: c)!
    #expect(slash.query == "hea")
    #expect(MarkdownEditing.blocks(matching: "hea").map(\.title) == ["Heading 1", "Heading 2", "Heading 3"])
    #expect(MarkdownEditing.blocks(matching: "todo") == [.checklist])
    #expect(render(MarkdownEditing.apply(.heading2, t, slash: slash.range)) == "Notes\n## |")
    #expect(MarkdownEditing.slashQuery("a/b", caret: 3) == nil, "slash inside a word is not a command")
    let (t2, c2) = caret("- item /num|")
    let s2 = MarkdownEditing.slashQuery(t2, caret: c2)!
    #expect(render(MarkdownEditing.apply(.numbered, t2, slash: s2.range)) == "1. item |", "replaces the existing list prefix")
    let (t3, c3) = caret("/co|")
    #expect(render(MarkdownEditing.apply(.code, t3, slash: MarkdownEditing.slashQuery(t3, caret: c3)!.range)) == "```\n|\n```")
}

@Test func checkboxesToggle() {
    #expect(MarkdownEditing.toggleCheckbox("- [ ] task\nnext", at: 3) == "- [x] task\nnext")
    #expect(MarkdownEditing.toggleCheckbox("  - [x] sub", at: 5) == "  - [ ] sub")
    #expect(MarkdownEditing.toggleCheckbox("no box", at: 1) == nil)
}

@Test func wrapKeepsEdgeSpacesOutside() {
    let e = MarkdownEditing.toggleWrap("Ship the plan", selection: NSRange(location: 4, length: 5), marker: "*")
    #expect(e.text == "Ship *the* plan")
    #expect(e.selection == NSRange(location: 6, length: 3))
}

@Test func linkKeepsEdgeSpacesOutside() {
    let e = MarkdownEditing.link("so agents can", selection: NSRange(location: 2, length: 8), url: "https://example.com")
    #expect(e.text == "so [agents](https://example.com) can")
}

@Test func mentionsFindPeopleAndInsertLinks() throws {
    // The query starts at an `@` that opens a word, and may hold one space.
    #expect(MarkdownEditing.mentionQuery("Hi @ma", caret: 6)?.query == "ma")
    #expect(MarkdownEditing.mentionQuery("@", caret: 1)?.query == "")
    #expect(MarkdownEditing.mentionQuery("cc @Maya C", caret: 10)?.query == "Maya C")
    #expect(MarkdownEditing.mentionQuery("mail me@example.com", caret: 19) == nil)
    #expect(MarkdownEditing.mentionQuery("@Maya Chen is", caret: 13) == nil)
    let users = [User(row: ["id": "u1", "name": "Maya Chen"])!, User(row: ["id": "u2", "name": "Jonas Weber"])!,
                 User(row: ["id": "u3", "name": "Admin", "email": "admin@example.com"])!]
    #expect(MarkdownEditing.people(users, matching: "").map(\.id) == ["u3", "u2", "u1"])
    #expect(MarkdownEditing.people(users, matching: "we").map(\.id) == ["u2"])
    #expect(MarkdownEditing.people(users, matching: "mc").map(\.id) == ["u1"])
    let q = MarkdownEditing.mentionQuery("Ask @jo", caret: 7)!
    let e = MarkdownEditing.mention("Ask @jo", range: q.range, userId: "u2", name: "Jonas Weber")
    #expect(e.text == "Ask [@Jonas Weber](tangent://user/u2) ")
    #expect(e.selection.location == (e.text as NSString).length)
}

@Test func underlineWrapsAndUnwrapsWithTags() {
    let u = MarkdownEditing.underline
    let e = MarkdownEditing.toggleWrap("Ship the plan", selection: NSRange(location: 4, length: 4), open: u.open, close: u.close)
    #expect(e.text == "Ship <u>the</u> plan")
    #expect(e.selection == NSRange(location: 8, length: 3))
    let back = MarkdownEditing.toggleWrap(e.text, selection: e.selection, open: u.open, close: u.close)
    #expect(back.text == "Ship the plan")
    let inside = MarkdownEditing.toggleWrap("Ship <u>the</u> plan", selection: NSRange(location: 5, length: 10), open: u.open, close: u.close)
    #expect(inside.text == "Ship the plan")
    // Same-marker wrapping is unchanged.
    #expect(MarkdownEditing.toggleWrap("a b", selection: NSRange(location: 2, length: 1), marker: "**").text == "a **b**")
}

@Test func formatBarTogglesLineBlocks() {
    // Plain line → bulleted, caret follows the text.
    let a = MarkdownEditing.toggleLine(.bulleted, "first\nsecond", selection: NSRange(location: 8, length: 0))
    #expect(a.text == "first\n- second")
    #expect(a.selection.location == 10)
    // Bulleted again → plain.
    let b = MarkdownEditing.toggleLine(.bulleted, a.text, selection: a.selection)
    #expect(b.text == "first\nsecond")
    #expect(b.selection.location == 8)
    // Bulleted → checklist replaces the marker rather than nesting it.
    let c = MarkdownEditing.toggleLine(.checklist, "- task", selection: NSRange(location: 6, length: 0))
    #expect(c.text == "- [ ] task")
    #expect(MarkdownEditing.toggleLine(.checklist, c.text, selection: NSRange(location: 10, length: 0)).text == "task")
    // Numbered with any number, and quotes, toggle off.
    #expect(MarkdownEditing.toggleLine(.numbered, "3. step", selection: NSRange(location: 7, length: 0)).text == "step")
    #expect(MarkdownEditing.toggleLine(.quote, "> said", selection: NSRange(location: 6, length: 0)).text == "said")
    // Heading 2 on a heading 1 switches level.
    #expect(MarkdownEditing.toggleLine(.heading2, "# Title", selection: NSRange(location: 7, length: 0)).text == "## Title")
}
