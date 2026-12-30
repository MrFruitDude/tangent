import Foundation
import Testing
@testable import TangentKit

// REV-34: the metadata block parser, REV-32 attribution, REV-33 risk scores, REV-13 merge
// methods, and the PR view's decoding (wave 13 `pr-detail`).

@Test func extensionBlocksAreFoundAndStripped() {
    let p = PRExtension.parse("Looks good.\n<!-- tangent:extension {\"version\":1,\"plugins\":[{\"plugin\":\"onBehalfOf\",\"agent\":\"Claude\",\"model\":\"claude-opus-5-5\"}]} -->")
    #expect(p.text == "Looks good.")
    #expect(p.blocks.count == 1)
    #expect(p.onBehalfOf == PRExtension.Agent(agent: "claude", model: "claude-opus-5-5"))
    #expect(p.onBehalfOf?.name == "Claude")
    #expect(p.visible)
    // The compatible marker reads the same; other HTML comments stay in the text.
    let q = PRExtension.parse("<!-- reviewer note --> Ship it <!-- linear:extension {\"version\":1,\"plugins\":[{\"plugin\":\"onBehalfOf\",\"agent\":\"devin\"}]} -->")
    #expect(q.text == "<!-- reviewer note --> Ship it")
    #expect(q.onBehalfOf?.agent == "generic")
    #expect(q.onBehalfOf?.name == "Agent")
}

@Test func malformedOrForeignBlocksAreIgnored() {
    for body in [
        "<!-- tangent:extension {\"version\":2,\"plugins\":[{\"plugin\":\"riskScore\",\"level\":2}]} -->",
        "<!-- tangent:extension {\"version\":1,\"plugins\":[]} -->",
        "<!-- tangent:extension {\"version\":1,\"plugins\":[{\"level\":2}]} -->",
        "<!-- tangent:extension not json -->",
        "<!-- tangent:extension {\"version\":1.5,\"plugins\":[{\"plugin\":\"x\"}]} -->",
    ] {
        let p = PRExtension.parse(body)
        #expect(p.blocks.isEmpty, "\(body)")
        #expect(p.text.isEmpty, "the block is removed from the text either way")
    }
    // An unterminated comment is left alone.
    #expect(PRExtension.parse("text <!-- tangent:extension {").text == "text <!-- tangent:extension {")
}

@Test func blockOnlyCommentsAreHiddenUnlessAskedToStay() {
    let only = PRExtension.parse("<!-- tangent:extension {\"version\":1,\"plugins\":[{\"plugin\":\"riskScore\",\"level\":2}]} -->")
    #expect(!only.visible)
    let kept = PRExtension.parse("<!-- tangent:extension {\"version\":1,\"visible\":true,\"plugins\":[{\"plugin\":\"riskScore\",\"level\":2}]} -->")
    #expect(kept.visible)
    let keptByPlugin = PRExtension.parse("<!-- tangent:extension {\"version\":1,\"plugins\":[{\"plugin\":\"riskScore\",\"level\":2,\"visible\":true}]} -->")
    #expect(keptByPlugin.visible)
    // Attribution can be hidden; the comment still shows.
    let quiet = PRExtension.parse("Done. <!-- tangent:extension {\"version\":1,\"plugins\":[{\"plugin\":\"onBehalfOf\",\"agent\":\"codex\",\"visible\":false}]} -->")
    #expect(quiet.onBehalfOf == nil)
    #expect(quiet.visible)
    // A model over 200 characters is dropped, the agent kept.
    let long = PRExtension.parse("x <!-- tangent:extension {\"version\":1,\"plugins\":[{\"plugin\":\"onBehalfOf\",\"agent\":\"codex\",\"model\":\"\(String(repeating: "m", count: 201))\"}]} -->")
    #expect(long.onBehalfOf == PRExtension.Agent(agent: "codex", model: nil))
}

@Test func riskScoresAreValidatedStrictlyAndOrdered() throws {
    func score(_ json: String) -> PRExtension.RiskScore? {
        PRExtension.parse("<!-- tangent:extension {\"version\":1,\"plugins\":[\(json)]} -->").risk
    }
    let r = try #require(score(#"{"plugin":"riskScore","level":2,"explanations":["Touches auth"],"areas":[{"name":"Docs","level":1},{"name":"Auth","level":3,"explanation":"Token checks"},{"name":"Sync","level":3}]}"#))
    #expect(r.level == 3, "raised to the highest area")
    #expect(r.areas.map(\.name) == ["Auth", "Sync", "Docs"], "highest first, ties in order")
    #expect(r.areas[0].explanation == "Token checks")
    #expect(r.explanations == ["Touches auth"])
    #expect(PRExtension.RiskScore.title(r.level) == "High risk")
    #expect(score(#"{"plugin":"riskScore","level":2,"override":true,"areas":[{"name":"Auth","level":4}]}"#)?.level == 2)
    #expect(score(#"{"plugin":"riskScore","level":1,"sha":"0123456789ABCDEF0123456789abcdef01234567"}"#)?.sha == "0123456789abcdef0123456789abcdef01234567")
    let nine = (1...9).map { "\"e\($0)\"" }.joined(separator: ",")
    for bad in [
        #"{"plugin":"riskScore","level":0}"#,
        #"{"plugin":"riskScore","level":2.5}"#,
        #"{"plugin":"riskScore","level":2,"colour":"red"}"#,
        #"{"plugin":"riskScore","level":2,"override":"yes"}"#,
        #"{"plugin":"riskScore","level":2,"sha":"abc"}"#,
        #"{"plugin":"riskScore","level":2,"explanations":[""]}"#,
        "{\"plugin\":\"riskScore\",\"level\":2,\"explanations\":[\(nine)]}",
        #"{"plugin":"riskScore","level":2,"areas":[{"name":"A","level":2,"weight":3}]}"#,
        #"{"plugin":"riskScore","level":2,"areas":[{"name":"Line one\nline two","level":2}]}"#,
        "{\"plugin\":\"riskScore\",\"level\":2,\"areas\":[{\"name\":\"\(String(repeating: "n", count: 61))\",\"level\":2}]}",
        #"{"plugin":"riskScore","level":2,"areas":[{"name":"Ok","level":2},{"name":"Bad","level":9}]}"#,
    ] {
        #expect(score(bad) == nil, "\(bad)")
    }
}

@Test func mergeMethodIsBoundedByTheRepository() {
    #expect(MergeMethod.effective(preference: "rebase", allowed: ["squash", "rebase"], repoDefault: nil) == "rebase")
    #expect(MergeMethod.effective(preference: "rebase", allowed: ["squash", "merge"], repoDefault: "MERGE") == "merge")
    #expect(MergeMethod.effective(preference: "rebase", allowed: ["squash", "merge"], repoDefault: nil) == "squash")
    #expect(MergeMethod.effective(preference: "ask", allowed: ["squash"], repoDefault: "SQUASH") == nil)
    #expect(UserSettings(row: ["id": "s", "user_id": "me"])?.mergeMethod == "squash")
    #expect(UserSettings(row: ["id": "s", "user_id": "me", "merge_method": "ask"])?.mergeMethod == "ask")
}

@Test func prRefsReadAttachmentsAndAddresses() {
    #expect(PRRef("tangent-dev/tangent#21") == PRRef(repo: "tangent-dev/tangent", number: 21))
    #expect(PRRef("https://github.com/tangent-dev/tangent/pull/21") == PRRef(repo: "tangent-dev/tangent", number: 21))
    #expect(PRRef("https://acme.ghe.com/acme/app/pull/4")?.host == "acme.ghe.com")
    #expect(PRRef("not a ref") == nil)
    #expect(PRReaction.emoji("+1") == "👍")
    #expect(PRReaction.name("🎉") == "hooray")
}

private let detailJSON = """
{"host":"github.com","repo":"tangent-dev/tangent","number":21,"url":"https://github.com/tangent-dev/tangent/pull/21","title":"Sync step 21",
 "body":"Resume.\\n<!-- tangent:extension {\\"version\\":1,\\"plugins\\":[{\\"plugin\\":\\"riskScore\\",\\"level\\":2}]} -->","state":"open","draft":false,
 "author":{"login":"lee","avatar_url":null,"type":"User"},"created_at":"2026-12-08T09:00:00Z","updated_at":"2026-12-08T09:30:00Z",
 "head":{"ref":"feat/sync-2","sha":"0123"},"base":{"ref":"feat/sync-1"},"additions":42,"deletions":7,"changed_files":3,"commits":2,
 "labels":[{"name":"bug","color":"d73a4a"}],"repo_labels":[{"name":"bug","color":"d73a4a","description":"Broken"},{"name":"perf","color":"0e8a16","description":null}],
 "requested_reviewers":[{"login":"maya","avatar_url":null,"type":"User"}],"on_behalf_of":null,
 "acting_as":{"mode":"user","login":"maya"},"can":{"comment":true,"review":true,"merge":true,"react":true,"labels":true},
 "activity":[
  {"kind":"comment","id":301,"author":{"login":"kim","avatar_url":null,"type":"User"},"body":"Flag?","created_at":"2026-12-08T10:00:00Z","url":null,"reactions":{"+1":2},"on_behalf_of":null,"hidden":false},
  {"kind":"review","id":9001,"author":{"login":"kim","avatar_url":null,"type":"User"},"state":"CHANGES_REQUESTED","body":"One thing.","created_at":"2026-12-08T10:30:00Z","url":null,"threads":[501],"on_behalf_of":null,"hidden":false},
  {"kind":"comment","id":303,"author":{"login":"risk-bot[bot]","avatar_url":null,"type":"Bot"},"body":"<!-- tangent:extension {} -->","created_at":"2026-12-08T12:00:00Z","url":null,"reactions":{},"on_behalf_of":null,"hidden":true}
 ],
 "threads":[{"id":501,"review_id":9001,"path":"server/src/sync.rs","line":42,"start_line":null,"side":"RIGHT","diff_hunk":"@@ -40,3 +40,5 @@\\n fn a() {\\n+    resume();","outdated":false,"commit_id":"0123",
   "comments":[{"kind":"review_comment","id":501,"author":{"login":"kim","avatar_url":null,"type":"User"},"body":"Too early.","created_at":"x","updated_at":null,"url":null,"reactions":{"eyes":1},"on_behalf_of":null,"hidden":false}]}],
 "checks":{"state":"failure","total":3,"passed":1,"failed":1,"pending":1,"items":[{"name":"ci/test","state":"failure","required":true,"url":null}]},
 "merge":{"state":"BLOCKED","ready":false,"mergeable":false,"unmet":["Required check ci/test failed"],"can_bypass":true,"review_decision":"CHANGES_REQUESTED","allowed":["squash","merge"],"preference":"squash","default":"squash","head_sha":"0123"},
 "risk":{"level":3,"title":"High risk","supplied_level":2,"override":false,"sha":null,"explanations":["Touches sync"],"areas":[{"name":"Sync","level":3,"explanation":null}],"reporter":{"login":"lee","avatar_url":null,"type":"User"},"updated_at":"2026-12-08T09:30:00Z"},
 "stack":{"kind":"inferred","position":1,"items":[{"number":20,"title":"Step 20","state":"open","head":"feat/sync-1","base":"main","url":null,"review":"APPROVED","checks":"success"},{"number":21,"title":"Sync step 21","state":"open","head":"feat/sync-2","base":"feat/sync-1","url":null,"current":true,"review":"CHANGES_REQUESTED","checks":"failure"}]}}
"""

@Test func pullRequestDetailDecodes() throws {
    let d = try PullRequestDetail.decode(Data(detailJSON.utf8))
    #expect(d.ref == PRRef(repo: "tangent-dev/tangent", number: 21))
    #expect(d.visibleActivity.map(\.id) == [301, 9001])
    #expect(d.activity[1].verb == "requested changes")
    #expect(d.thread(501)?.hunkTail().last?.kind == .added)
    #expect(d.checks.summary == "1 failing, 1 of 3 passed")
    #expect(d.merge.canBypass && d.merge.unmet == ["Required check ci/test failed"])
    #expect(d.risk?.areas.first?.name == "Sync")
    #expect(d.stack?.items.first(where: { $0.current == true })?.number == 21)
    #expect(d.activity[0].reactions == ["+1": 2])
    #expect(PRExtension.parse(d.body ?? "").risk?.level == 2)
    #expect(d.stateTitle == "Open")
}

@Test func diffRowsCarryLineNumbersForThreads() {
    let diff = """
    diff --git a/server/src/sync.rs b/server/src/sync.rs
    index 3f2a1c0..8b9d4e2 100644
    --- a/server/src/sync.rs
    +++ b/server/src/sync.rs
    @@ -41,4 +41,5 @@ impl Session {
         fn on_wake(&mut self) {
    -        self.socket.close();
    +        let since = self.replica.last_seq();
    +        self.socket.resume(since);
         }
    diff --git a/README.md b/README.md
    @@ -1,1 +1,2 @@
     # Tangent
    +Fast.
    """
    let rows = PRDiffRow.parse(diff)
    #expect(rows.filter { $0.kind == .file }.map(\.path) == ["server/src/sync.rs", "README.md"])
    let added = rows.filter { $0.kind == .added }
    #expect(added.map(\.newLine) == [42, 43, 2])
    #expect(added[0].anchor?.line == 42 && added[0].anchor?.side == "RIGHT")
    let removed = rows.first { $0.kind == .removed }
    #expect(removed?.oldLine == 42 && removed?.anchor?.side == "LEFT")
    let closing = rows.last { $0.kind == .context && $0.path == "server/src/sync.rs" }
    #expect(closing?.newLine == 44 && closing?.oldLine == 43)
    #expect(added[2].path == "README.md")
}

@Test func stackMergeRequiresPositiveConfirmation() throws {
    func result(_ json: String, id: String? = nil) throws -> PRMergeOutcome {
        try PRActions.mergeResult(Data(json.utf8), id: id, method: "squash")
    }
    #expect(try result(#"{"status":"pending","uuid":"abcd","merged":false}"#) == .pending("abcd"))
    #expect(try result(#"{"status":"pending"}"#, id: "abcd") == .pending("abcd"))
    #expect(try result(#"{"status":"enqueued"}"#) == .enqueued)
    #expect(try result(#"{"status":"failed","message":"Checks failed"}"#) == .failed("Checks failed"))
    #expect(try result(#"{"status":"merged"}"#) == .merged(method: "squash", bypassed: false))
    #expect(try result(#"{"merged":true,"method":"rebase","bypassed":true}"#) == .merged(method: "rebase", bypassed: true))
    #expect(try result(#"{"merged":false}"#) == .failed("GitHub did not confirm the merge."))
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    let stack = try decoder.decode(PRStack.self, from: Data(#"{"kind":"native","position":1,"items":[],"merge_numbers":[20,21]}"#.utf8))
    #expect(stack.mergeSummary == "Merging this stack includes #20, #21.")
}

@Test func pullRequestTasksStayOnTheReviewedRevision() throws {
    let ref = PRRef(repo: "studio/web", number: 69)
    let head = String(repeating: "ab", count: 20)
    for task in PullRequestTask.allCases {
        let data = try #require(task.body(issue: "TNG-2", ref: ref, branch: "fix/export", head: head, instructions: "  Check values  "))
        let body = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
        #expect(body["draft_pull_request"] as? Bool == false)
        #expect(body["instructions"] as? String == (task == .rebase ? "" : "Check values"))
        let pr = try #require(body["pull_request"] as? [String: Any])
        #expect(pr["task"] as? String == task.rawValue)
        #expect(pr["head"] as? String == head)
        #expect(pr["branch"] as? String == "fix/export")
        #expect(pr["number"] as? Int == 69)
        #expect(task.body(issue: "TNG-2", ref: ref, branch: "fix/export", head: "HEAD", instructions: "") == nil)
        #expect(task.body(issue: "TNG-2", ref: PRRef(repo: ref.repo, number: 69, host: "other"), branch: "x", head: head, instructions: "") == nil)
    }
}

/// The timeline runs in time order; commits from before the opening follow it, and a thread that
/// no review carries has a row of its own. An older server that sends neither still opens.
@Test func timelineIsInOrder() throws {
    let person = #"{"login":"lee"}"#
    let json = """
    {"host":"github.com","repo":"a/b","number":1,"title":"T","state":"merged","draft":false,"author":\(person),"head":{},"base":{},"labels":[],"repo_labels":[],"requested_reviewers":[],
     "acting_as":{"mode":"user"},"can":{"comment":true,"review":true,"merge":true,"react":true,"labels":true},"created_at":"2026-12-08T09:00:00Z","merged_at":"2026-12-09T09:00:00Z","merged_by":{"login":"kim"},
     "activity":[{"kind":"comment","id":1,"author":\(person),"body":"Hi","created_at":"2026-12-08T11:00:00Z"},{"kind":"review","id":2,"author":{"login":"ci[bot]"},"body":"","state":"APPROVED","created_at":"2026-12-08T10:00:00Z","threads":[5]}],
     "threads":[{"id":5,"path":"x","side":"RIGHT","outdated":false,"resolved":true,"comments":[{"kind":"review_comment","id":5,"author":\(person),"body":"a","created_at":"2026-12-08T10:00:00Z"}]},
                {"id":6,"path":"y","side":"RIGHT","outdated":false,"comments":[{"kind":"review_comment","id":6,"author":\(person),"body":"b","created_at":"2026-12-08T12:00:00Z"}]}],
     "history":[{"sha":"aaa","title":"early","at":"2026-12-01T09:00:00Z","author":\(person)},{"sha":"bbb","title":"late","at":"2026-12-08T10:30:00Z","author":\(person)}],
     "checks":{"state":"none","total":0,"passed":0,"failed":0,"pending":0,"items":[]},"merge":{"state":"UNKNOWN","ready":false,"unmet":[],"can_bypass":false,"allowed":[],"preference":"squash"},"partial":false}
    """
    let d = try PullRequestDetail.decode(Data(json.utf8))
    #expect(d.timeline.map(\.id) == ["opened", "commit-aaa", "review-2", "commit-bbb", "comment-1", "thread-6", "merged"])
    #expect(d.commentCount == 3, "the empty approval isn't a comment; its code comment is")
    #expect(d.looseThreads.map(\.id) == [6] && d.threads[0].resolved == true && d.threads[1].resolved == nil)
    #expect(!d.isPartial && d.activity[1].author.name == "ci")
    let old = try PullRequestDetail.decode(Data(json.replacingOccurrences(of: #""history":"#, with: #""other":"#).replacingOccurrences(of: #","partial":false"#, with: "").utf8))
    #expect(old.history == nil && !old.isPartial && old.timeline.first?.id == "opened")
}
