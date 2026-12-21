import Foundation
import Testing
@testable import TangentKit

/// An issue with a description, a thread with two replies, an inline comment and a custom emoji,
/// as the server sends them.
@MainActor
private func fixture(me: String = "u1") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true],
                  ["id": "u3", "name": "Gil Guest", "role": "guest", "active": true],
                  ["id": "u4", "name": "Sam Secret", "role": "member", "active": true],
                  ["id": "bot", "name": "GitHub", "kind": "system", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"], ["id": "t2", "key": "SEC", "name": "Secret", "private": true]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"], ["id": "m2", "team_id": "t1", "user_id": "u2"],
                         ["id": "m3", "team_id": "t1", "user_id": "u3"], ["id": "m4", "team_id": "t2", "user_id": "u4"],
                         ["id": "m5", "team_id": "t1", "user_id": "u4"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Login", "state_id": "s1", "priority": 0, "label_ids": [], "sort_order": 1,
             "description": "The login button is misaligned. The login button is fine on Chrome.", "creator_id": "u1",
             "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-01T00:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Second", "state_id": "s1", "priority": 0, "label_ids": [], "sort_order": 2,
             "description": "", "creator_id": "u1", "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-01T00:00:00.000Z"],
        ],
        "comments": [
            ["id": "c1", "issue_id": "i1", "user_id": "u2", "body": "Which **font**?\nIt looks off.", "created_at": "2026-01-02T00:00:00.000Z"],
            ["id": "r1", "issue_id": "i1", "user_id": "u1", "parent_id": "c1", "body": "Inter", "created_at": "2026-01-02T01:00:00.000Z"],
            ["id": "r2", "issue_id": "i1", "user_id": "u2", "parent_id": "c1", "body": "Thanks", "created_at": "2026-01-02T02:00:00.000Z"],
            ["id": "a1", "issue_id": "i1", "user_id": "u1", "body": "Only on Safari?", "anchor_quote": "login button is fine", "anchor_offset": 37,
             "created_at": "2026-01-03T00:00:00.000Z"],
        ],
        "custom_emoji": [["id": "e1", "name": "shipit", "file_id": "f1", "url": "/api/files/f1", "creator_id": "u2"]],
        "issue_subscriptions": [["id": "sub1", "issue_id": "i1", "user_id": "u1"]],
    ], seq: 1)
    return ws
}

// MARK: ISS-33 anchors

@Test func anchorSurvivesEditsAroundItAndPicksTheNearestOccurrence() {
    let text = "The login button is misaligned. The login button is fine on Chrome."
    // Left on the second "login button" (offset 36): found there, not on the first.
    #expect(InlineAnchor.locate(quote: "login button", offset: 36, in: text) == NSRange(location: 36, length: 12))
    #expect(InlineAnchor.locate(quote: "login button", offset: 4, in: text) == NSRange(location: 4, length: 12))
    // Text added before it moves it along; the nearest occurrence still wins.
    let edited = "Summary: two problems.\n\n" + text
    #expect(InlineAnchor.locate(quote: "login button is fine", offset: 36, in: edited) == NSRange(location: 60, length: 20))
    let nearest = InlineAnchor.locate(quote: "login button", offset: 36, in: edited)
    #expect(nearest?.location == 28, "the occurrence closest to where it was left")
    // Edited away: no anchor. Empty quotes never match.
    #expect(InlineAnchor.locate(quote: "login button is fine", offset: 36, in: "The login button works now.") == nil)
    #expect(InlineAnchor.locate(quote: "", offset: 0, in: text) == nil)
    // UTF-16 offsets: emoji before the quote count as two units each.
    #expect(InlineAnchor.locate(quote: "fine", offset: 0, in: "👍👍 fine") == NSRange(location: 5, length: 4))
}

@MainActor @Test func inlineCommentsQuoteTheDescriptionAndFollowItsEdits() throws {
    let ws = try fixture()
    var anchors = ws.inlineAnchors(issueId: "i1")
    #expect(anchors.map(\.comment.id) == ["a1"])
    #expect(anchors.first?.range == NSRange(location: 36, length: 20))
    #expect(ws.addInlineComment(issueId: "i1", body: "x", quote: "not in there", offset: 0) == nil, "the quote must be in the description")
    let id = try #require(ws.addInlineComment(issueId: "i1", body: "Typo?", quote: "misaligned", offset: 20))
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.data == ["issue_id": "i1", "body": "Typo?", "anchor_quote": "misaligned", "anchor_offset": 20])
    #expect(ws.comments[id]?.isInline == true && ws.comments[id]?.userId == "u1")
    // The description is rewritten around the quote: the highlight follows; removed, it drops.
    ws.updateIssues(["i1"], ["description": "Note: the login button is fine on Chrome only."])
    anchors = ws.inlineAnchors(issueId: "i1")
    #expect(anchors.first { $0.comment.id == "a1" }?.range == NSRange(location: 10, length: 20))
    #expect(anchors.first { $0.comment.id == id }?.range == nil)
}

// MARK: ISS-29 resolve

@MainActor @Test func resolvingAThreadSendsOnlyTheResolutionAndReopeningClearsTheAnswer() throws {
    let ws = try fixture()
    ws.resolveThread("r1")
    #expect(ws.store.outbox().isEmpty, "a reply is not a thread")
    ws.resolveThread("c1", answer: "r1")
    let m = try #require(ws.store.outbox().last)
    #expect(m.kind == "update" && m.id == "c1" && Set(m.data.keys) == ["resolved_at", "resolving_comment_id"] && m.data["resolving_comment_id"] == "r1")
    #expect(ws.comments["c1"]?.isResolved == true && ws.answer(of: "c1")?.id == "r1" && ws.comments["c1"]?.resolvedBy == "u1")
    ws.reopenThread("c1")
    #expect(ws.store.outbox().last?.data == ["resolved_at": .null])
    #expect(ws.comments["c1"]?.isResolved == false && ws.answer(of: "c1") == nil)
    // An answer from another thread is not sent.
    ws.resolveThread("c1", answer: "a1")
    #expect(ws.store.outbox().last?.data["resolving_comment_id"] == nil)
}

// MARK: EDIT-18 shortcodes and the picker

@Test func shortcodeLookupAndCompletion() {
    #expect(EmojiCatalog.emoji(named: "tada") == "🎉")
    #expect(EmojiCatalog.emoji(named: ":+1:") == "👍" && EmojiCatalog.emoji(named: "thumbsup") == "👍")
    #expect(EmojiCatalog.emoji(named: "ROCKET") == "🚀")
    #expect(EmojiCatalog.emoji(named: "no_such_emoji") == nil)
    #expect(EmojiCatalog.name(of: "🔥") == "fire")
    #expect(EmojiCatalog.search("roc").first?.emoji == "🚀", "names starting with the query come first")
    #expect(EmojiCatalog.search("heart").contains { $0.emoji == "😍" }, "then names containing it")
    #expect(EmojiCatalog.isEmoji("🇨🇭") && EmojiCatalog.isEmoji("👩‍💻") && EmojiCatalog.isEmoji("👍🏾") && EmojiCatalog.isEmoji("❤️"))
    #expect(!EmojiCatalog.isEmoji("a") && !EmojiCatalog.isEmoji("ab") && !EmojiCatalog.isEmoji("1"))

    // `:` then two characters opens completion; times, URLs and words never do.
    let q = EmojiShortcodes.query("Ship it :ta", caret: 11)
    #expect(q?.query == "ta" && q?.range == NSRange(location: 8, length: 3))
    #expect(EmojiShortcodes.query(":fi", caret: 3)?.query == "fi")
    #expect(EmojiShortcodes.query("Ship it :t", caret: 10) == nil, "one character is not enough")
    #expect(EmojiShortcodes.query("at 10:30", caret: 8) == nil)
    #expect(EmojiShortcodes.query("see http://example", caret: 18) == nil)
    #expect(EmojiShortcodes.query("word:ta", caret: 7) == nil)
    #expect(EmojiShortcodes.query("a :ta b", caret: 7) == nil, "a space ends it")
    let done = EmojiShortcodes.insert("🎉", in: "Ship it :ta", range: NSRange(location: 8, length: 3))
    #expect(done.text == "Ship it 🎉 " && done.caret == 11)
    // Typing the closing colon of a known name turns it into the emoji.
    let typed = EmojiShortcodes.completed("Ship it :rocket:", caret: 16)
    #expect(typed?.emoji == "🚀" && typed?.range == NSRange(location: 8, length: 8))
    #expect(EmojiShortcodes.completed("Ship it :shipit:", caret: 16) == nil, "custom emoji stay as text")
}

@MainActor @Test func pickerChoicesPutCustomEmojiFirstAndOfferAnyUnicodeEmoji() throws {
    let ws = try fixture()
    let ship = ws.emojiChoices(matching: "shi")
    #expect(ship.first == EmojiChoice(value: ":shipit:", name: "shipit", imageURL: "/api/files/f1"))
    #expect(ws.emojiChoices(matching: "", limit: 3).map(\.value) == [":shipit:", "😀", "😃"])
    #expect(ws.emojiChoices(matching: "🦤").first?.value == "🦤", "an emoji Tangent has no name for still works")
    #expect(ws.customEmoji(for: ":shipit:")?.url == "/api/files/f1" && ws.customEmoji(for: "🎉") == nil)
    // Reactions on the issue body and on comments reuse the generic table.
    ws.toggleReaction(":shipit:", on: .issue("i1"))
    ws.toggleReaction("👍", on: .comment("c1"))
    #expect(ws.reactionGroups(on: .issue("i1")).map(\.emoji) == [":shipit:"])
    #expect(ws.reactionGroups(on: .comment("c1")).first?.mine == true)
}

@MainActor @Test func customEmojiAreAddedByAdminsOnly() throws {
    let member = try fixture()
    #expect(member.addCustomEmoji(name: "party", fileId: "f2") == nil)
    member.removeCustomEmoji("e1")
    #expect(member.store.outbox().isEmpty)
    let admin = try fixture(me: "u2")
    let id = try #require(admin.addCustomEmoji(name: ":Party:", fileId: "f2"))
    #expect(admin.store.outbox().last?.data == ["name": "party", "file_id": "f2"])
    #expect(admin.customEmoji[id]?.url == "/api/files/f2" && admin.sortedCustomEmoji.map(\.name) == ["party", "shipit"])
    admin.removeCustomEmoji("e1")
    #expect(admin.store.outbox().last?.kind == "delete")
}

// MARK: ISS-26, ISS-27 links and issues from comments

@MainActor @Test func commentLinksAndIssuesFromComments() throws {
    let ws = try fixture()
    let server = URL(string: "https://tangent.example.com/")!
    #expect(ws.commentLink("c1", server: server) == "https://tangent.example.com/comment/c1")
    #expect(ws.commentLink("c1", server: nil) == "tangent://comment/c1")
    #expect(Workspace.commentId(fromLink: URL(string: "tangent://comment/c1")!) == "c1")
    #expect(Workspace.commentId(fromLink: URL(string: "https://tangent.example.com/comment/c1")!) == "c1")
    #expect(Workspace.commentId(fromLink: URL(string: "https://tangent.example.com/issue/c1")!) == nil)

    let f = try #require(ws.issueFields(fromComment: "c1", server: server))
    #expect(f.teamId == "t1" && f.title == "Which **font**?")
    #expect(f.description == "> Which **font**?\n> It looks off.\n\n— Jonas Weber in [TNG-1](https://tangent.example.com/comment/c1)")
}

// MARK: ISS-41 following in bulk and for others

@MainActor @Test func followingInBulkAndForOthers() throws {
    let ws = try fixture()
    #expect(ws.followState(["i1", "i2"]) == .some)
    ws.setFollowing(["i1", "i2"], true)
    #expect(ws.store.outbox().count == 1, "only the issue not yet followed")
    #expect(ws.followState(["i1", "i2"]) == .all)
    ws.setFollowing(["i1", "i2"], true, userId: "u2")
    let batch = ws.store.outbox().suffix(2)
    #expect(batch.allSatisfy { $0.entity == "issue_subscriptions" && $0.data["user_id"] == "u2" })
    #expect(ws.subscribers(of: "i2").map(\.name) == ["Jonas Weber", "Maya Chen"])
    ws.setFollowing(["i1", "i2"], false)
    #expect(ws.followState(["i1", "i2"]) == .none && ws.followState(["i1"], userId: "u2") == .all)
    // Who can be added: people who see the issues (the guest is in TNG; integrations never).
    #expect(ws.possibleFollowers(["i1"]).map(\.name) == ["Gil Guest", "Jonas Weber", "Maya Chen", "Sam Secret"])
}
