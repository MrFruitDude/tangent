import Foundation
import Testing
@testable import TangentKit

// Wave 31 fix pass: ISS-36 (delegate changes in the activity feed) and EDIT-26 (captions are
// one row per video and issue, found by their video).

@MainActor
private func workspace(captions: [Row] = []) -> Workspace {
    let ws = Workspace(store: try! LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [
            ["id": "u1", "name": "Maya Chen", "color": "#E5484D"],
            ["id": "a1", "name": "Coder", "color": "#000", "kind": "app", "agent": ["assignable": true, "mentionable": true, "teams": ["t1"]]],
            ["id": "a2", "name": "Reviewer", "color": "#000", "kind": "app", "agent": ["assignable": true, "mentionable": true, "teams": ["t1"]]],
        ],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 2]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Banner", "priority": 0, "sort_order": 1, "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Copy", "priority": 0, "sort_order": 2, "label_ids": []],
        ],
        "media_captions": captions,
    ], seq: 1)
    ws.meId = "u1"
    return ws
}

@MainActor
@Test func iss36DelegateChangesShowInTheActivityFeed() {
    let ws = workspace()
    func line(_ from: String?, _ to: String?) -> String? {
        ws.describe(HistoryEntry(kind: "changed", at: "2026-12-11T10:00:00.000Z", actorId: "u1", field: "delegate_id", from: from.map(JSON.string) ?? .null, to: to.map(JSON.string) ?? .null))
    }
    #expect(line(nil, "a1") == "delegated the issue to Coder")
    #expect(line("a1", "a2") == "changed the delegate from Coder to Reviewer")
    #expect(line("a2", nil) == "removed the delegate Reviewer")
    #expect(line(nil, "gone") == "delegated the issue to a removed agent")
}

@MainActor
@Test func edit26CaptionsAreOneRowPerVideoAndIssueFoundByTheirVideo() {
    let ws = workspace(captions: [
        ["id": "cap-1", "issue_id": "i1", "file_id": "vid-1", "language": "en", "cues": [["start": 0, "end": 1, "text": "the laptop wakes"]], "text": "the laptop wakes"],
        ["id": "cap-2", "issue_id": "i2", "file_id": "vid-1", "language": "en", "cues": [["start": 0, "end": 1, "text": "the copy"]], "text": "the copy"],
    ])
    #expect(ws.captions(forFileURL: "/api/files/vid-1", issue: "i1")?.text == "the laptop wakes")
    #expect(ws.captions(forFileURL: "https://tangent.example/api/files/vid-1", issue: "i2")?.text == "the copy")
    #expect(ws.captions(forFileURL: "/api/files/vid-1") != nil, "any issue's captions of the video when no issue is given")
    #expect(ws.captions(forFileURL: "/api/files/vid-9") == nil)
    #expect(ws.captionText(issue: "i2") == "the copy")
    // Rows from before the fix (id = the video's file id, no file_id) still work.
    let old = workspace(captions: [["id": "vid-3", "issue_id": "i1", "language": "en", "cues": [], "text": "old"]])
    #expect(old.captions(forFileURL: "/api/files/vid-3", issue: "i1")?.text == "old")
}

/// VIEW-38: an AI filter answer lands only on the view the request started from; a person who
/// switched views meanwhile keeps that view's filter as it is.
@Test func view38AIFilterAnswersLandOnlyOnTheViewTheyStartedFrom() {
    #expect(AIFilterRules.lands(startedOn: "team/t1", now: "team/t1"))
    #expect(!AIFilterRules.lands(startedOn: "team/t1", now: "mine/assigned"))
    #expect(!AIFilterRules.lands(startedOn: "team/t1", now: "team/t1#tab2"))
    #expect(AIFilterRules.movedOn.contains("wasn't applied"))
}
