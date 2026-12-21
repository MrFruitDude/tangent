import Foundation
import Testing
@testable import TangentKit

/// The last gaps of EDIT-12 (every Mermaid diagram type), EDIT-17 (every preview from the
/// server; dismissing the paste choice keeps a link) and EDIT-20 (pull request mentions are live
/// links; the caret never stops inside a chip).

@MainActor private func workspace() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 12, "title": "Login fails offline", "state_id": "s1", "priority": 3, "label_ids": [], "sort_order": 1,
             "description": "", "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-02T00:00:00.000Z"],
        ],
        "attachments": [["id": "a1", "issue_id": "i1", "kind": "pull_request", "title": "Retry login offline", "url": "https://github.com/acme/app/pull/42",
                         "metadata": ["state": "open", "number": 42], "created_at": "2026-01-02T00:00:00.000Z"]],
        "pull_requests": [["id": "pr7", "user_id": "u1", "pr_key": "github.com/acme/api#7", "host": "github.com", "repo": "acme/api", "number": 7,
                           "title": "Add retries to the uploader", "url": "https://github.com/acme/api/pull/7", "state": "open", "draft": true]],
    ], seq: 1)
    return ws
}

// MARK: EDIT-20

@Test @MainActor func pullRequestMentionsShowTheCurrentTitleAndState() throws {
    let ws = try workspace()
    let md = "See [#42 Old title](https://github.com/acme/app/pull/42), [#7 Add retry](https://github.com/acme/api/pull/7), [files](https://github.com/acme/app/pull/42/files) and [#9 x](https://github.com/acme/app/issues/9)."
    let chips = MarkdownBlocks.mentionChips(in: md)
    #expect(chips.map(\.kind) == [.pullRequest, .pullRequest], "only links that read as a pull request mention")
    #expect((md as NSString).substring(with: chips[0].label) == "#42 Old title", "the Markdown keeps its label")
    // From the issue's Git attachment: the title and state it has now.
    #expect(ws.mentionDisplay(chips[0], in: md) == Workspace.MentionDisplay(text: "#42 Retry login offline", icon: .pullRequest("open"), isLive: true))
    ws.apply(ops: [Op(seq: 2, entity: "attachments", id: "a1", kind: "upsert",
                      data: ["id": "a1", "issue_id": "i1", "kind": "pull_request", "title": "Retry login when offline", "url": "https://github.com/acme/app/pull/42",
                             "metadata": ["state": "merged", "number": 42], "created_at": "2026-01-02T00:00:00.000Z"])])
    #expect(ws.mentionDisplay(chips[0], in: md) == Workspace.MentionDisplay(text: "#42 Retry login when offline", icon: .pullRequest("merged"), isLive: true))
    // From the pull requests the server keeps for me (Reviews): a draft reads as one.
    #expect(ws.mentionDisplay(chips[1], in: md) == Workspace.MentionDisplay(text: "#7 Add retries to the uploader", icon: .pullRequest("draft"), isLive: true))
    // An address with a trailing slash or fragment is the same pull request.
    #expect(ws.mentionDisplay(kind: .pullRequest, url: "https://github.com/acme/app/pull/42/#top", stored: "#42").isLive)
    // Unknown: the stored label.
    #expect(ws.mentionDisplay(kind: .pullRequest, url: "https://github.com/x/y/pull/1", stored: "#1 Elsewhere") == Workspace.MentionDisplay(text: "#1 Elsewhere", icon: nil, isLive: false))
}

@Test @MainActor func mentionMenuOffersPullRequestsFromReviewsToo() throws {
    let ws = try workspace()
    let found = ws.mentionObjects(matching: "retries")
    #expect(found.first?.kind == .pullRequest)
    #expect(found.first?.markdown == "[#7 Add retries to the uploader](https://github.com/acme/api/pull/7)")
    // Typing the key of an issue finds it (`@TNG-12`), and a pull request in both lists shows once.
    #expect(ws.mentionObjects(matching: "TNG-12").first?.url == "tangent://issue/TNG-12")
    ws.apply(ops: [Op(seq: 2, entity: "pull_requests", id: "pr42", kind: "upsert",
                      data: ["id": "pr42", "user_id": "u1", "repo": "acme/app", "number": 42, "title": "Retry login offline", "url": "https://github.com/acme/app/pull/42", "state": "open"])])
    #expect(ws.mentionObjects(matching: "retry login").filter { $0.kind == .pullRequest }.count == 1)
}

@Test func caretNeverStopsInsideAChip() {
    let md = "See [TNG-12 Login fails](tangent://issue/TNG-12) now"
    let chip = MarkdownBlocks.mentionChips(in: md)[0].range
    let start = chip.location, end = NSMaxRange(chip)
    // Arrow right from before the chip: past it. Arrow left from after it: before it.
    #expect(MarkdownBlocks.snapCaret(start + 1, chips: [chip], from: start) == end)
    #expect(MarkdownBlocks.snapCaret(end - 1, chips: [chip], from: end) == start)
    // A click or a jump into it: the nearer edge.
    #expect(MarkdownBlocks.snapCaret(start + 3, chips: [chip], from: nil) == start)
    #expect(MarkdownBlocks.snapCaret(end - 3, chips: [chip], from: nil) == end)
    // Its edges and the text around it are left alone.
    for loc in [0, start, end, end + 2] { #expect(MarkdownBlocks.snapCaret(loc, chips: [chip], from: nil) == loc) }
    // Delete next to a chip takes the whole chip, never half of its Markdown.
    #expect(MarkdownBlocks.chipDeletion(at: end, chips: [chip], backward: true) == chip)
    #expect(MarkdownBlocks.chipDeletion(at: start, chips: [chip], backward: false) == chip)
    #expect(MarkdownBlocks.chipDeletion(at: start, chips: [chip], backward: true) == nil)
    #expect(MarkdownBlocks.chipDeletion(at: end + 1, chips: [chip], backward: true) == nil)
}

// MARK: EDIT-17

@Test func everySupportedLinkIsARichPreviewFromTheServer() throws {
    typealias P = MarkdownBlocks.EmbedProvider
    let cases: [(String, P, RichEmbedKind)] = [
        ("https://vimeo.com/76979871", .vimeo, .video),
        ("https://miro.com/app/board/uXjVN1a2b3c=/", .miro, .frame),
        ("https://codepen.io/ada/pen/KKbVpQx", .codepen, .frame),
        ("https://github.com/tangent-dev/tangent/pull/7", .github, .link),
        ("https://docs.google.com/document/d/PUBLICdoc_123/edit", .googleDocs, .link),
    ]
    for (url, provider, kind) in cases {
        #expect(P.of(url) == provider, "\(url)")
        #expect(P.of(url)?.rich == kind, "\(url)")
    }
    #expect(P.allCases.allSatisfy { $0.rich != nil }, "no preview is drawn from a title the app fetched itself")
    // A page with no card of its own (a private document) is drawn as a plain link card.
    let priv = try JSONDecoder().decode(RichEmbed.self, from: Data(#"{"url":"u","provider":"google_docs","kind":"link","status":"error","error":{"code":"no_preview","message":"m"},"fetchedAt":"x","refreshes":0}"#.utf8))
    #expect(priv.isPlainCard && priv.kind == .link)
    let card = try JSONDecoder().decode(RichEmbed.self, from: Data(#"{"url":"u","provider":"github","kind":"link","title":"PR","image":"/api/embeds/images/a","status":"ok","fetchedAt":"x","refreshes":0}"#.utf8))
    #expect(!card.isPlainCard)
}

@Test func dismissingThePasteChoiceKeepsAPlainLink() {
    let url = "https://vimeo.com/76979871"
    let p = MarkdownBlocks.pasteURL("Watch: ", selection: NSRange(location: 7, length: 0), url: url)
    #expect(MarkdownBlocks.linkEmbeds(in: p.edit.text).count == 1, "while the choice is open the address stands alone")
    let kept = MarkdownBlocks.dismissEmbedChoice(p.edit.text, range: p.range)?.text ?? ""
    #expect(kept.contains("[\(url)](\(url))"))
    let embedsLeft = MarkdownBlocks.linkEmbeds(in: kept)
    #expect(embedsLeft.isEmpty, "Esc, like the plain-link choice, leaves a plain link")
    // Once the address was edited away, dismissing changes nothing.
    #expect(MarkdownBlocks.dismissEmbedChoice("Watch: something else", range: p.range) == nil)
}

// MARK: EDIT-12

@Test func everyMermaidDiagramTypeIsRecognised() {
    let sources: [(String, String)] = [
        ("flowchart LR\nA-->B", "flowchart"), ("graph TD\nA-->B", "flowchart"), ("sequenceDiagram\nA->>B: hi", "sequence"),
        ("classDiagram\nA <|-- B", "class"), ("stateDiagram-v2\n[*] --> A", "state"), ("erDiagram\nA ||--o{ B : has", "er"),
        ("gantt\ntitle P\nsection S\nT :a, 2026-01-01, 3d", "gantt"), ("pie title Pets\n\"Dogs\" : 3", "pie"), ("journey\ntitle Day", "journey"),
        ("gitGraph\ncommit", "git"), ("mindmap\n  root((Plan))", "mindmap"), ("timeline\ntitle History", "timeline"),
        ("quadrantChart\ntitle Q", "quadrant"), ("xychart-beta\ntitle Sales", "xychart"), ("sankey-beta\nA,B,1", "sankey"),
        ("requirementDiagram\nrequirement r {\nid: 1\n}", "requirement"), ("C4Context\ntitle System", "c4"), ("block-beta\ncolumns 3", "block"),
        ("packet-beta\n0-15: \"Port\"", "packet"), ("kanban\n  Todo", "kanban"), ("architecture-beta\nservice db(database)[DB]", "architecture"),
        // Front matter and init directives before the type, as Mermaid allows.
        ("---\ntitle: Checkout\n---\nflowchart TD\nA-->B", "flowchart"), ("%%{init: {'theme':'forest'}}%%\npie\n\"A\": 1", "pie"),
    ]
    for (src, type) in sources { #expect(Mermaid.diagramType(src) == type, "\(src)") }
    #expect(Mermaid.diagramType("hello world") == nil)
    #expect(Mermaid.diagramType("") == nil)
    // The slash command is "/diagram".
    #expect(MarkdownEditing.blocks(matching: "diagram").first == .mermaid)
}
