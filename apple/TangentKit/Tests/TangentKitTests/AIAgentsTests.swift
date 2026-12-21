import Foundation
import Testing
@testable import TangentKit

// Wave 31 `ai-agents`: ISS-39 (built-in coding tools and the standing prompt), VIEW-38 (AI
// filter: decoding and merging), ISS-30 (thread summaries), EDIT-26 (captions and search),
// ISS-36 (set, swap and clear the delegate locally).

@MainActor
private func fixture(settings: Row? = nil, extra: [String: [Row]] = [:]) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    var entities: [String: [Row]] = [
        "users": [
            ["id": "u1", "name": "Maya Chen", "handle": "maya", "color": "#E5484D"],
            ["id": "u2", "name": "Bo Park", "color": "#5E6AD2"],
            ["id": "a1", "name": "Coder", "color": "#000", "kind": "app", "agent": ["assignable": true, "mentionable": true, "teams": ["t1"]]],
            ["id": "a2", "name": "Reviewer", "color": "#000", "kind": "app", "agent": ["assignable": true, "mentionable": true, "teams": ["t1"]]],
        ],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 2]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"]],
        "labels": [["id": "bug", "name": "Bug", "color": "#E5484D"]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Banner flickers", "state_id": "s-todo", "priority": 2, "sort_order": 1,
             "label_ids": ["bug"], "assignee_id": "u2", "description": "It's the **sync** banner.\n\n![repro.mp4](/api/files/vid-1)", "created_at": "2026-12-01T10:00:00Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Other", "state_id": "s-todo", "priority": 0, "sort_order": 0, "label_ids": []],
        ],
        "comments": [
            ["id": "c1", "issue_id": "i1", "user_id": "u2", "body": "Happens after sleep.", "created_at": "2026-12-01T11:00:00Z"],
        ],
        "workspace": [["id": "workspace", "name": "Acme", "url_key": "acme"]],
    ]
    if let settings { entities["user_settings"] = [settings.merging(["id": "set-1", "user_id": "u1"]) { a, _ in a }] }
    for (k, v) in extra { entities[k] = v }
    ws.replaceAll(entities: entities, seq: 1)
    ws.meId = "u1"
    return ws
}

// MARK: ISS-39

@MainActor
@Test func iss39PromptCarriesTheIssueAndMyStandingInstructions() throws {
    let server = URL(string: "https://tangent.example")!
    let plain = try fixture()
    let context = plain.issuePrompt(try #require(plain.issues["i1"]), url: "https://tangent.example/issue/TNG-1")
    // All of the issue: title, description, link, branch, labels, status, priority, assignee, discussion.
    #expect(context.hasPrefix("Work on issue TNG-1: Banner flickers\n\nIt's the **sync** banner."))
    for line in ["Issue: https://tangent.example/issue/TNG-1", "Branch: maya/tng-1-banner-flickers", "Labels: Bug", "Status: Todo", "Priority: High", "Assignee: Bo Park", "Comments:", "- Bo Park: Happens after sleep."] {
        #expect(context.contains(line), "\(line)")
    }

    // A template with the context placeholder.
    let ws = try fixture(settings: ["coding_prompt": "Plan first.\n\n{{issue.context}}\n\nBranch {{issue.branchName}} for {{issue.identifier}}."])
    let p = ws.issuePrompt(try #require(ws.issues["i1"]), url: "u")
    #expect(p.hasPrefix("Plan first.\n\nWork on issue TNG-1: Banner flickers"))
    #expect(p.hasSuffix("Branch maya/tng-1-banner-flickers for TNG-1."))
    // Standing instructions alone: the context comes first.
    let only = try fixture(settings: ["coding_prompt": "Always write a short plan before changing code."])
    let q = only.issuePrompt(try #require(only.issues["i1"]), url: "u")
    #expect(q.hasPrefix("Work on issue TNG-1") && q.hasSuffix("\n\nAlways write a short plan before changing code."))
    // Copy as prompt and custom links use the same prompt.
    let pb = RecordingPasteboard()
    #expect(only.copyPrompt("i1", to: pb, server: server)?.hasSuffix("before changing code.") == true)

    #expect(PromptTemplate.problem("{{issue.context}} {{issue.title}}") == nil)
    #expect(PromptTemplate.problem("{{issue.secret}}") == "Unknown variable {{issue.secret}}.")
    #expect(PromptTemplate.problem("{{issue.title") == "A {{ has no closing }}.")
    #expect(PromptTemplate.problem(String(repeating: "x", count: 4001)) != nil)
}

@MainActor
@Test func iss39BuiltInToolsBuildCursorLinksAndTerminalCommands() throws {
    let server = URL(string: "https://tangent.example")!
    let ws = try fixture(settings: ["coding_builtin": ["codex", "cursor"], "coding_terminal": "ghostty", "coding_prompt": "Don't touch it's config."])
    #expect(ws.enabledBuiltinTools == [.cursor, .codex], "Tangent's order, only the ones switched on")

    // Cursor: its prompt link, the prompt percent-encoded; the issue starts.
    guard case .url(let url) = try #require(ws.builtinLaunch("i1", tool: .cursor, server: server)) else { Issue.record("not a link"); return }
    #expect(url.absoluteString.hasPrefix("cursor://anysphere.cursor-deeplink/prompt?text=Work%20on%20issue%20TNG-1%3A%20Banner%20flickers"))
    #expect(!url.absoluteString.contains(" ") && url.absoluteString.hasSuffix("Don%27t%20touch%20it%27s%20config."))
    #expect(ws.issues["i1"]?.stateId == "s-prog")

    // Codex: a .command file for Ghostty, the prompt one shell word however it's written.
    guard case .terminal(let t) = try #require(ws.builtinLaunch("i2", tool: .codex, server: server, workDir: "/Users/maya/code/app", skipStart: true)) else { Issue.record("not a terminal"); return }
    #expect(t.terminal == .ghostty && t.terminal.bundleIdentifier == "com.mitchellh.ghostty")
    #expect(t.fileName == "tangent-tng-2-codex.command")
    #expect(t.command.hasPrefix("codex 'Work on issue TNG-2: Other"))
    #expect(t.command.contains("Don'\"'\"'t touch it'\"'\"'s config.'"))
    #expect(t.script.hasPrefix("#!/bin/zsh -l\n") && t.script.contains("cd '/Users/maya/code/app' || exit 1\n"))
    #expect(ws.issues["i2"]?.stateId == "s-todo", "⌥ skips starting")
    #expect(ShellQuote.quote("$(rm -rf ~); `x`") == "'$(rm -rf ~); `x`'")

    // A very long prompt still makes a link Cursor accepts.
    let long = CursorLink.url(prompt: String(repeating: "word ", count: 5000))!
    #expect(long.absoluteString.count <= CursorLink.limit)

    // Switching tools on and off keeps Tangent's order.
    ws.setBuiltinTool(.claudeCode, on: true)
    #expect(ws.mySettings.codingBuiltin == ["cursor", "claude_code", "codex"])
    ws.setBuiltinTool(.cursor, on: false)
    #expect(ws.enabledBuiltinTools == [.claudeCode, .codex])
    #expect(CodingTerminal.allCases.map(\.title) == ["System default", "Ghostty", "Warp", "iTerm"])
}

// MARK: VIEW-38

@MainActor
@Test func view38AIFilterDecodesAndAddsToTheViewsFilter() throws {
    let json = """
    {"filter": {"match": "all", "conditions": [{"field": "assignee", "op": "in", "values": ["u1"]}, {"field": "priority", "op": "in", "values": ["1", "2"]}], "timeZone": "Europe/Zurich"},
     "dropped": [{"condition": {"field": "label", "op": "in", "values": ["x"]}, "reason": "unknown label x"}], "model": "claude-test", "text": "my urgent stuff"}
    """
    let r = try JSONDecoder().decode(AIFilterResult.self, from: Data(json.utf8))
    #expect(r.filter.conditions.count == 2 && r.filter.timeZone == "Europe/Zurich")
    #expect(AIFilterRules.droppedNote(r) == "Left out one condition: unknown label x.")

    // Matching: the AI's filter works like any filter (the same JSON the views keep).
    let ws = try fixture()
    let mine = ws.issues.values.filter { r.filter.matches($0, in: ws) }
    #expect(mine.isEmpty, "Maya has no urgent or high issues")
    let bo = try JSONDecoder().decode(ViewFilter.self, from: Data(#"{"match":"all","conditions":[{"field":"assignee","op":"in","values":["u2"]},{"field":"priority","op":"in","values":["2"]}]}"#.utf8))
    #expect(ws.issues.values.filter { bo.matches($0, in: ws) }.map(\.id) == ["i1"])

    // Added to what the view has: both hold.
    let current = ViewFilter(match: .all, conditions: [FilterCondition(.label, .in, ["bug"])])
    let merged = AIFilterRules.merge(current, r.filter)
    #expect(merged.match == .all && merged.conditions.count == 3 && merged.timeZone == "Europe/Zurich")
    #expect(AIFilterRules.merge(ViewFilter(), r.filter) == r.filter)
    let any = ViewFilter(match: .any, conditions: [FilterCondition(.label, .in, ["bug"])])
    let wrapped = AIFilterRules.merge(any, r.filter)
    #expect(wrapped.groups.count == 2 && wrapped.conditions.isEmpty && wrapped.groups[0].match == .any)

    #expect(AIFilterRules.problem("  ") == "Describe the issues you want to see.")
    #expect(AIFilterRules.problem(String(repeating: "x", count: 501)) != nil)
    #expect(AIFilterRules.problem("bugs due this week") == nil)
}

// MARK: ISS-30

@MainActor
@Test func iss30ThreadSummariesDecodeAndTheTeamSettingSyncs() throws {
    let ws = try fixture(extra: [
        "comments": [
            ["id": "c1", "issue_id": "i1", "user_id": "u2", "body": "Wait a second?", "created_at": "2026-12-01T11:00:00Z", "resolved_at": "2026-12-01T12:00:00Z",
             "thread_summary": ["status": "ready", "text": "The banner waits one second.", "model": "claude-test"]],
            ["id": "c2", "issue_id": "i2", "user_id": "u2", "body": "x", "created_at": "2026-12-01T11:00:00Z", "resolved_at": "2026-12-01T12:00:00Z", "thread_summary": ["status": "pending"]],
            ["id": "c3", "issue_id": "i2", "user_id": "u2", "body": "y", "created_at": "2026-12-01T11:00:00Z", "thread_summary": ["status": "failed", "error": "No AI provider is connected"]],
            ["id": "c4", "issue_id": "i2", "user_id": "u2", "body": "z", "created_at": "2026-12-01T11:00:00Z"],
        ],
    ])
    #expect(ws.comments["c1"]?.threadSummary?.line == "The banner waits one second.")
    #expect(ws.comments["c2"]?.threadSummary?.line == "Summarizing…")
    #expect(ws.comments["c3"]?.threadSummary?.line == "No summary: No AI provider is connected.")
    #expect(ws.comments["c4"]?.threadSummary == nil)

    #expect(ws.teams["t1"]?.resolvedThreadSummaries == false)
    ws.setResolvedThreadSummaries(team: "t1", true)
    #expect(ws.teams["t1"]?.resolvedThreadSummaries == true)
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "teams" && m.data["resolved_thread_summaries"] == .bool(true))
}

// MARK: EDIT-26

@MainActor
@Test func edit26CaptionsBecomeWebVTTAndSearchFindsWhatIsSaid() throws {
    let segments = [
        SpeechSegment(start: 0.0, duration: 0.4, text: "The"), SpeechSegment(start: 0.4, duration: 0.3, text: "sync"),
        SpeechSegment(start: 0.7, duration: 0.5, text: "banner"), SpeechSegment(start: 1.2, duration: 0.6, text: "flickers"),
        // A pause: a new cue.
        SpeechSegment(start: 3.0, duration: 0.5, text: "after"), SpeechSegment(start: 3.5, duration: 0.4, text: "the"),
        SpeechSegment(start: 3.9, duration: 0.6, text: "laptop"), SpeechSegment(start: 4.5, duration: 0.5, text: "wakes"),
    ]
    let cues = WebVTT.cues(segments)
    #expect(cues.map(\.text) == ["The sync banner flickers", "after the laptop wakes"])
    let vtt = WebVTT.file(cues)
    #expect(vtt == "WEBVTT\n\n00:00:00.000 --> 00:00:01.800\nThe sync banner flickers\n\n00:00:03.000 --> 00:00:05.000\nafter the laptop wakes\n")
    // Long speech breaks every eight words.
    let many = (0..<20).map { SpeechSegment(start: Double($0) * 0.3, duration: 0.3, text: "w\($0)") }
    #expect(WebVTT.cues(many).map { $0.text.split(separator: " ").count } == [8, 8, 4])

    #expect(MediaFiles.videos(in: "Look ![repro.mp4](/api/files/vid-1) and ![shot.png](/api/files/img-1)").map(\.id) == ["vid-1"])
    #expect(MediaFiles.fileId("https://t.example/api/files/abc-123") == "abc-123")

    let ws = try fixture(extra: ["media_captions": [
        ["id": "vid-1", "issue_id": "i1", "file_id": "vid-1", "vtt_file_id": "vtt-1", "language": "en-US",
         "cues": [["start": 0, "end": 1.8, "text": "The sync banner flickers"], ["start": 3, "end": 5, "text": "after the laptop wakes"]],
         "text": "The sync banner flickers\nafter the laptop wakes"],
    ]])
    let c = try #require(ws.captions(forFileURL: "/api/files/vid-1"))
    #expect(c.cue(at: 0.5)?.text == "The sync banner flickers" && c.cue(at: 2.0) == nil && c.cue(at: 4.9)?.text == "after the laptop wakes")
    // Search finds the issue by what is said in its video, with the caption as the snippet.
    let hits = ws.searchIssues("laptop wakes").hits
    #expect(hits.map(\.issue.id) == ["i1"])
    #expect(hits.first?.snippet?.source == .caption && hits.first?.snippet?.text == "after the laptop wakes")
    #expect(ws.searchIssues("trackpad").hits.isEmpty)
}

// MARK: ISS-36

@MainActor
@Test func iss36SetSwapAndClearTheDelegateKeepTheAssignee() throws {
    let ws = try fixture()
    ws.setDelegate(["i1"], to: "a1")
    #expect(ws.issues["i1"]?.delegateId == "a1" && ws.issues["i1"]?.assigneeId == "u2")
    ws.setDelegate(["i1"], to: "a2")
    #expect(ws.issues["i1"]?.delegateId == "a2" && ws.issues["i1"]?.assigneeId == "u2")
    ws.setDelegate(["i1"], to: nil)
    #expect(ws.issues["i1"]?.delegateId == nil && ws.issues["i1"]?.assigneeId == "u2")
    // Picking an agent from the assignee list delegates (the server makes me the owner of an
    // unassigned issue in the same write; `agent_apps.rs`).
    #expect(ws.pickAssignee(["i2"], "a1") == .delegate("a1"))
    #expect(ws.issues["i2"]?.delegateId == "a1" && ws.issues["i2"]?.assigneeId == nil)
    let sent = ws.store.outbox().filter { $0.entity == "issues" }.map { $0.data["delegate_id"] }
    #expect(sent == [.string("a1"), .string("a2"), .null, .string("a1")])
}
