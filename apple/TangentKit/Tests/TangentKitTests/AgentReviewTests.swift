import Foundation
import Testing
@testable import TangentKit

// Guided reviews and agent coding-session review (wave 31 `agent-review`): the Guide's model
// and display options (REV-15, REV-16), the live agent diff (REV-36) and the conflict draft
// (REV-38).

private let guideJSON = """
{"enabled": true, "repo": "tangent-dev/tangent", "number": 40, "head_sha": "c3c3", "model": "claude-opus-5-5", "generated_at": "2026-12-11T10:00:00Z",
 "sections": [
  {"id": "s1", "title": "Resume from the last seq", "kind": "core", "explanation": "Why.", "files": ["server/src/sync.rs"]},
  {"id": "s2", "title": "Tests and generated files", "kind": "supporting", "explanation": "Cover it.", "files": ["server/tests/sync_resume.rs", "web/src/generated/schema.ts", "Cargo.lock", "README.md"]}
 ],
 "files": [{"path": "server/src/sync.rs", "category": "implementation", "additions": 4, "deletions": 2}],
 "reviewed": ["README.md"], "truncated": false}
"""

private let testDiff = """
diff --git a/server/tests/sync_resume.rs b/server/tests/sync_resume.rs
new file mode 100644
--- /dev/null
+++ b/server/tests/sync_resume.rs
@@ -0,0 +1,9 @@
+#[test]
+fn resumes_from_the_last_seq() {}
+
+#[tokio::test]
+async fn resume_after_sleep() {}
+
+fn helper() {}
+#[test]
+fn helper_is_not_a_test_but_this_is() {}
diff --git a/web/src/session.test.ts b/web/src/session.test.ts
--- a/web/src/session.test.ts
+++ b/web/src/session.test.ts
@@ -1,2 +1,3 @@
 describe("session", () => {
-  it("closes on sleep", () => {})
+  it("resumes on wake", () => {})
+  test('keeps the seq', () => {})
"""

@Test func guidesDecodeAndLayOutWithDisplayOptions() throws {
    let g = try PRGuide.decode(Data(guideJSON.utf8))
    #expect(g.enabled && g.sections.count == 2 && g.sections[0].isCore && !g.sections[1].isCore)
    #expect(PRGuide.kindTitle(g.sections[0]) == "Core change")
    #expect(g.reviewed == ["README.md"])
    let off = try PRGuide.decode(Data(#"{"enabled": false, "repo": "a/b", "number": 1}"#.utf8))
    #expect(!off.enabled && off.sections.isEmpty)

    let attrs = GitAttributes("web/src/generated/** linguist-generated=true\n")
    var display = GuideDisplay()
    // Defaults: tests minimized, reviewed files folded, nothing hidden.
    var l = GuideLayout.sections(g, attributes: attrs, display: display, reviewed: ["README.md"])
    let rows = l[1].rows
    #expect(rows.map(\.path) == ["server/tests/sync_resume.rs", "web/src/generated/schema.ts", "Cargo.lock", "README.md"])
    #expect(rows.map(\.category) == [.test, .generated, .generated, .documentation])
    #expect(rows.map(\.collapsed) == [true, false, false, true])
    #expect(rows[0].testPreview && !rows[1].testPreview)
    #expect(GuideLayout.hiddenText(l) == nil)
    #expect(GuideLayout.progress(g, reviewed: ["README.md"]) == "1 of 5 files reviewed")
    // Expanding a minimized test opens it; collapsing a file I opened closes it.
    l = GuideLayout.sections(g, attributes: attrs, display: display, reviewed: [], expanded: ["server/tests/sync_resume.rs"], collapsed: ["server/src/sync.rs"])
    #expect(l[1].rows[0].collapsed == false && l[0].rows[0].collapsed == true)
    // Minimize tests off; test files as source.
    display.minimizeTests = false
    display.testFiles = .source
    l = GuideLayout.sections(g, attributes: attrs, display: display, reviewed: [])
    #expect(l[1].rows[0].collapsed == false && l[1].rows[0].testPreview == false)
    // Hide generated and hide reviewed.
    display.hideGenerated = true
    display.hideReviewed = true
    l = GuideLayout.sections(g, attributes: attrs, display: display, reviewed: ["README.md"])
    #expect(l[1].rows.map(\.path) == ["server/tests/sync_resume.rs"])
    #expect(l[1].hidden == 3)
    #expect(GuideLayout.hiddenText(l) == "3 files hidden by display options")
}

@Test func testPreviewsListTheTestCases() {
    let files = UnifiedDiff.parse(testDiff)
    #expect(TestPreview.cases(in: files[0]) == ["resumes_from_the_last_seq", "resume_after_sleep", "helper_is_not_a_test_but_this_is"])
    #expect(TestPreview.cases(in: files[1]) == ["resumes on wake", "keeps the seq"])
}

@Test func liveDiffsRefreshOnlyWhenTheRevisionMoves() throws {
    var s = LiveDiffState()
    #expect(s.summary == "No changes yet")
    let first = try AgentLiveDiff.decode(Data("""
    {"session_id": "s1", "revision": 1, "changed": true, "diff": "diff --git a/src/sync.rs b/src/sync.rs\\n--- a/src/sync.rs\\n+++ b/src/sync.rs\\n@@ -1,2 +1,2 @@\\n-a\\n+b\\n c\\n",
     "uncommitted": ["src/sync.rs"], "branch": "tng-4-resume", "commits": [], "working": true,
     "commit_signing": {"required": true, "can_commit": false, "reason": "No key.", "person": "Ada", "fingerprint": null}}
    """.utf8))
    let c1 = s.apply(first)
    #expect(c1)
    #expect(s.revision == 1 && s.refreshes == 0 && s.working)
    #expect(s.summary == "1 file +1 −1 · 1 uncommitted")
    #expect(s.signing?.canCommit == false && s.signing?.reason == "No key.")
    let same = try AgentLiveDiff.decode(Data(#"{"session_id": "s1", "revision": 1, "changed": false, "working": true}"#.utf8))
    let c2 = s.apply(same)
    #expect(!c2)
    #expect(s.files.count == 1)
    let next = try AgentLiveDiff.decode(Data("""
    {"session_id": "s1", "revision": 2, "changed": true, "diff": "diff --git a/src/sync.rs b/src/sync.rs\\n--- a/src/sync.rs\\n+++ b/src/sync.rs\\n@@ -1,2 +1,2 @@\\n-a\\n+b\\n c\\ndiff --git a/src/seq.rs b/src/seq.rs\\nnew file mode 100644\\n--- /dev/null\\n+++ b/src/seq.rs\\n@@ -0,0 +1 @@\\n+x\\n",
     "uncommitted": [], "commits": [{"sha": "abcdef1234", "short": "abcdef1", "message": "Resume", "signed": true, "verified": true}], "working": false}
    """.utf8))
    let c3 = s.apply(next)
    #expect(c3)
    #expect(s.refreshes == 1 && s.summary == "2 files +2 −1" && s.commits.first?.verified == true && !s.working)
    #expect(LiveDiffState.pollSeconds(working: true) == 2 && LiveDiffState.pollSeconds(working: false) == nil)
    #expect(AgentReviewAPI.liveDiffPath(session: "s1", since: 2) == "/api/agent-sessions/s1/diff?since=2")
}

@Test func conflictDraftsNameTheBranchesAndFiles() throws {
    let c = try PRConflicts.decode(Data(#"{"repo": "tangent-dev/tangent", "number": 42, "url": "https://github.com/tangent-dev/tangent/pull/42", "conflicted": true, "head": "feat/options", "base": "main", "files": ["src/options.rs", "README.md"], "base_changed": 3}"#.utf8))
    let t = ConflictDraft.text(c)
    #expect(t.hasPrefix("Resolve the merge conflicts in tangent-dev/tangent#42 (feat/options into main): https://github.com/tangent-dev/tangent/pull/42"))
    #expect(t.contains("- src/options.rs\n- README.md"))
    #expect(t.hasSuffix("Merge main into feat/options, keep the intent of both changes, run the tests and push the result to feat/options."))
    let none = PRConflicts(repo: "a/b", number: 1, conflicted: true, head: nil, base: nil, files: [])
    #expect(ConflictDraft.text(none).contains("GitHub reports conflicts with the base branch."))
    #expect(AgentReviewAPI.guidePath(PRRef(repo: "a/b", number: 3, host: "ghe.example"), refresh: true) == "/api/github/pr/a/b/3/guide?host=ghe.example&refresh=1")
    let s = try CodeReviewSettings.decode(Data(#"{"guides_enabled": false, "guide_model": null, "require_signed_commits": true}"#.utf8))
    #expect(!s.guidesEnabled && s.requireSignedCommits && s.guideModel == nil)
    #expect(SigningKeyText.required(true) != nil && SigningKeyText.required(false) == nil)
}

/// Wave 31 fix (REV-36): the card stopped polling once the agent answered and never started again
/// when a follow-up prompt put the agent back to work.
@Test func liveDiffPollRestartsWhenAFollowUpMakesTheSessionWorkAgain() {
    // Working: poll every 2 s.
    #expect(LiveDiffPoll.next(serverWorking: true, sessionWorking: true) == 2)
    // The agent answered: the server and the synced session agree, so one last read and stop.
    #expect(LiveDiffPoll.next(serverWorking: false, sessionWorking: false) == nil)
    // A follow-up prompt arrives by sync before the next poll: the synced session works again,
    // so the card polls even though the server's last answer said it stopped.
    #expect(LiveDiffPoll.next(serverWorking: false, sessionWorking: true) == 2)
    // The server says it works before the session row synced: poll too.
    #expect(LiveDiffPoll.next(serverWorking: true, sessionWorking: false) == 2)
    // Nothing read yet: the synced session decides.
    #expect(LiveDiffPoll.next(serverWorking: nil, sessionWorking: true) == 2)
    #expect(LiveDiffPoll.next(serverWorking: nil, sessionWorking: false) == nil)
    // The card's polling task is keyed so that a session working again restarts it.
    #expect(LiveDiffPoll.key(session: "s1", working: false) != LiveDiffPoll.key(session: "s1", working: true))
    #expect(LiveDiffPoll.key(session: "s1", working: true) == LiveDiffPoll.key(session: "s1", working: true))
    #expect(LiveDiffPoll.key(session: "s1", working: true) != LiveDiffPoll.key(session: "s2", working: true))
}

@Test func reviewEvidenceRequiresTheSameHostRepoAndPullRequest() throws {
    let ref = PRRef(repo: "Tangent-dev/Tangent", number: 40)
    let url = "https://github.com/tangent-dev/tangent/pull/40"
    #expect(ReviewEvidence.matches(url + "/files#diff-123", ref: ref))
    for other in [url + "1", url.replacingOccurrences(of: "github.com", with: "enterprise.test"),
                  url.replacingOccurrences(of: "tangent-dev", with: "other"), "http://github.com/tangent-dev/tangent/pull/40"] {
        #expect(!ReviewEvidence.matches(other, ref: ref))
    }
    #expect(ReviewEvidence.matches("https://enterprise.test/org/repo/pull/3", ref: PRRef(repo: "org/repo", number: 3, host: "enterprise.test")))
}

@Test func reviewEvidenceDeduplicatesUploadsAndKeepsCredentialsLocal() throws {
    let base = try #require(URL(string: "http://127.0.0.1:8550"))
    let media = ReviewEvidence.collect(links: [
        .init(label: "Recording", url: "http://127.0.0.1:8550/api/files/f1"),
        .init(label: "foreign.png", url: "http://127.0.0.1:8551/api/files/f2"),
        .init(label: "Pull request", url: "https://github.com/org/repo/pull/3"),
        .init(label: "movie.mp4", url: "https://cdn.example/signed?id=3")
    ], markdown: ["![again](/api/files/f1) ![Empty state](/api/files/f3)", "`![code](https://example.org/a.png)` ![file](file:///tmp/a.png)"], server: base)
    #expect(media.map(\.label) == ["Recording", "movie.mp4", "Empty state"])
    #expect(ReviewEvidence.uploadPath(media[0].url, server: base) == "/api/files/f1")
    #expect(ReviewEvidence.uploadPath(media[1].url, server: base) == nil)
    for path in ["http://127.0.0.1:8551/api/files/id", "http://127.0.0.1:8550/api/files/../secret", "http://127.0.0.1:8550/api/files/a%2Fb"] {
        let url = try #require(URL(string: path))
        #expect(ReviewEvidence.uploadPath(url, server: base) == nil)
    }
}

@Test func delegationShowsSigningIntentWithoutPromisingVerification() {
    #expect(SigningKeyText.delegation(fingerprint: nil, required: true) == "Add a signing key to start coding.")
    #expect(SigningKeyText.delegation(fingerprint: nil, required: false) == "Commits will be unsigned.")
    #expect(SigningKeyText.delegation(fingerprint: "SHA256:abcdefghijklmnopqrstuvw", required: false) == "Sign with your key · SHA256:abcdefghijk…")
    #expect(SigningKeyText.delegation(fingerprint: "SHA256:abc", required: true) == "Sign with your key · SHA256:abc")
}
