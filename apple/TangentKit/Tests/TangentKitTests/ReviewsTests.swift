import Foundation
import Testing
@testable import TangentKit

// REV-01, REV-03..REV-07, REV-21, REV-40 (`Reviews.swift`): pull request rows, the two tabs and
// their order, grouping and subgrouping with finished groups last, sort, filters, fields,
// team requests, snooze, search and the sidebar badge.

private let now = Dates.parse("2026-12-09T15:00:00.000Z")!

private func pr(_ n: Int, author: String, authored: Bool = false, requested: Bool = false, team: Bool = false, participant: Bool = false,
                state: String = "open", draft: Bool = false, reviewers: [JSON] = [], labels: [String] = [], repo: String = "tangent-dev/tangent",
                checks: String? = nil, size: Int = 50, issues: [String] = [], updated: String = "2026-12-09T10:00:00.000Z",
                created: String = "2026-12-01T10:00:00.000Z", merged: String? = nil, snooze: (String, String?)? = nil) -> Row {
    var r: Row = [
        "id": .string("pr\(n)"), "user_id": "u1", "pr_key": .string("github.com/\(repo)#\(n)"), "host": "github.com", "repo": .string(repo), "number": .number(Double(n)),
        "title": .string("Pull request \(n)"), "preview": "Body", "url": .string("https://github.com/\(repo)/pull/\(n)"), "state": .string(state), "draft": .bool(draft),
        "author_login": .string(author), "reviewers": .array(reviewers), "labels": .array(labels.map { ["name": .string($0), "color": "ffffff"] }),
        "additions": .number(Double(size)), "deletions": 0, "changed_files": 2, "issue_ids": .array(issues.map(JSON.string)),
        "authored": .bool(authored), "requested": .bool(requested), "team_requested": .bool(team), "participant": .bool(participant),
        "team_requests": team ? [["slug": "core", "name": "Core", "mine": true]] : [],
        "updated_at": .string(updated), "created_at": .string(created),
    ]
    if let checks { r["checks"] = ["state": .string(checks), "failing": checks == "failure" ? ["lint"] : [], "total": 2] }
    if let merged { r["merged_at"] = .string(merged) }
    if let (mode, until) = snooze { r["snooze_mode"] = .string(mode); if let until { r["snoozed_until"] = .string(until) } }
    return r
}

@MainActor
private func fixture(settings: Row = [:], extra: [Row] = []) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    var s: Row = ["id": "rs1", "user_id": "u1", "enabled": true]
    for (k, v) in settings { s[k] = v }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Ada Admin"], ["id": "u2", "name": "Maya Chen"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"], ["id": "t2", "key": "WEB", "name": "Web"]],
        "workflow_states": [["id": "s", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 0]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Urgent one", "state_id": "s", "priority": 1, "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "i2", "team_id": "t2", "number": 2, "title": "Low one", "state_id": "s", "priority": 4, "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "review_settings": [s],
        "pull_requests": [
            pr(1, author: "maya", requested: true, reviewers: [["login": "ada-gh", "state": "requested"]], labels: ["perf"], checks: "failure", size: 600, issues: ["i2"], updated: "2026-12-09T12:00:00.000Z"),
            pr(2, author: "bo", team: true, labels: ["ui"], repo: "tangent-dev/web", size: 5, issues: ["i1"], updated: "2026-12-09T11:00:00.000Z"),
            pr(3, author: "bo", participant: true, reviewers: [["login": "ada-gh", "state": "approved"]], size: 1500, updated: "2026-12-08T11:00:00.000Z"),
            pr(4, author: "ada-gh", authored: true, reviewers: [["login": "maya", "state": "changes_requested"]], checks: "success", updated: "2026-12-09T09:00:00.000Z"),
            pr(5, author: "ada-gh", authored: true, draft: true, updated: "2026-12-07T09:00:00.000Z"),
            pr(6, author: "ada-gh", authored: true, state: "merged", updated: "2026-12-05T09:00:00.000Z", merged: "2026-12-05T09:00:00.000Z"),
            pr(7, author: "maya", requested: true, reviewers: [["login": "ada-gh", "state": "requested"]], snooze: ("time", "2026-12-09T18:00:00.000Z")),
            // Someone else's row never shows here.
            { var r = pr(8, author: "maya", requested: true); r["user_id"] = "u2"; r["id"] = "other"; return r }(),
        ] + extra,
    ], seq: 1)
    return ws
}

@MainActor @Test func rowsDecodeWithStatusSizeAndChecks() throws {
    let ws = try fixture()
    let p1 = try #require(ws.pullRequests["pr1"])
    #expect(p1.reference == "tangent-dev/tangent#1")
    #expect(p1.status == .reviewRequired)
    #expect(p1.checks == "failure" && p1.failingChecks == ["lint"] && p1.checkCount == 2)
    #expect(p1.sizeBucket == .l)
    #expect(ws.pullRequests["pr4"]?.status == .changesRequested)
    #expect(ws.pullRequests["pr3"]?.status == .approved)
    #expect(ws.pullRequests["pr5"]?.status == .draft)
    #expect(ws.pullRequests["pr6"]?.status == .merged)
    #expect(ws.pullRequests["pr2"]?.teamRequests == [.init(slug: "core", name: "Core", mine: true)])
    #expect(ws.reviewPriority(p1) == .low)
}

/// REV-03: two tabs, mine and waiting on me; their order is a saved setting.
@MainActor @Test func tabsSplitAuthoredFromAwaitingAndReorder() throws {
    let ws = try fixture()
    var q = ReviewQuery()
    q.grouping = .none
    #expect(ws.reviewItems(q, now: now).map(\.number) == [1, 2, 3])  // 7 is snoozed, 8 is not mine
    q.tab = .authored
    #expect(ws.reviewItems(q, now: now).map(\.number) == [4, 5])     // merged 6 hidden until "show closed"
    q.showClosed = true
    #expect(ws.reviewItems(q, now: now).map(\.number) == [4, 5, 6])
    #expect(ws.reviewSettings.tabOrder == [.awaiting, .authored])
    ws.moveReviewTab(.authored, toFront: true)
    #expect(ws.reviewSettings.tabOrder == [.authored, .awaiting])
    let reordered = try fixture(settings: ["tab_order": ["authored", "awaiting"]])
    #expect(reordered.reviewSettings.tabOrder == [.authored, .awaiting])
    let bad = try fixture(settings: ["tab_order": ["authored"]])
    #expect(bad.reviewSettings.tabOrder == [.awaiting, .authored], "an incomplete order falls back")
}

/// REV-04: group and subgroup by status, author, repository, team, size or priority; finished
/// groups last.
@MainActor @Test func groupingAndSubgroupingPinFinishedLast() throws {
    let ws = try fixture()
    var q = ReviewQuery()
    q.tab = .authored
    q.showClosed = true
    q.grouping = .status
    #expect(ws.reviewGroups(q, now: now).map(\.title) == ["Changes requested", "Draft", "Merged"])
    #expect(ws.reviewGroups(q, now: now).last?.finished == true)
    q.tab = .awaiting
    q.grouping = .repository
    #expect(ws.reviewGroups(q, now: now).map(\.title) == ["tangent-dev/tangent", "tangent-dev/web"])
    q.grouping = .author
    #expect(ws.reviewGroups(q, now: now).map(\.title) == ["bo", "maya"])
    q.grouping = .team
    #expect(ws.reviewGroups(q, now: now).map(\.title) == ["Core", "Web", "No team"])
    q.grouping = .size
    #expect(ws.reviewGroups(q, now: now).map(\.title) == ["XS", "L", "XL"])
    q.grouping = .priority
    #expect(ws.reviewGroups(q, now: now).map(\.title) == ["Urgent", "Low", "No priority"])
    q.grouping = .repository
    q.subgrouping = .status
    let groups = ws.reviewGroups(q, now: now)
    #expect(groups[0].subgroups.map(\.title) == ["Review required", "Reviewed by you"])
    #expect(groups[0].subgroups.map { $0.items.map(\.number) } == [[1], [3]])
    #expect(groups[1].subgroups.map(\.title) == ["Review required"])
    // Finished groups last, even when their order says otherwise; off keeps the natural order.
    var all = ReviewQuery()
    all.tab = .authored
    all.showClosed = true
    all.grouping = .author
    all.subgrouping = .none
    #expect(ws.reviewGroups(all, now: now).count == 1)
    let merged = try fixture(extra: [pr(9, author: "bo", participant: true, state: "closed", repo: "aaa/first")])
    var q2 = ReviewQuery()
    q2.showClosed = true
    q2.grouping = .repository
    #expect(merged.reviewGroups(q2, now: now).map(\.title) == ["tangent-dev/tangent", "tangent-dev/web", "aaa/first"])
    q2.finishedLast = false
    #expect(merged.reviewGroups(q2, now: now).map(\.title) == ["aaa/first", "tangent-dev/tangent", "tangent-dev/web"])
}

/// REV-05: sort, filters (GitHub labels included), drafts and closed toggles, failing checks.
@MainActor @Test func sortFiltersAndToggles() throws {
    let ws = try fixture()
    var q = ReviewQuery()
    q.grouping = .none
    q.sort = .size
    #expect(ws.reviewItems(q, now: now).map(\.number) == [3, 1, 2])
    q.sort = .priority
    #expect(ws.reviewItems(q, now: now).map(\.number) == [2, 1, 3])
    q.sort = .created
    q.sort = .repository
    #expect(ws.reviewItems(q, now: now).map(\.number) == [3, 1, 2])
    q.sort = .updated
    q.labels = ["perf"]
    #expect(ws.reviewItems(q, now: now).map(\.number) == [1])
    q.labels = []
    q.failingChecksOnly = true
    #expect(ws.reviewItems(q, now: now).map(\.number) == [1])
    q.failingChecksOnly = false
    q.statuses = [.approved]
    #expect(ws.reviewItems(q, now: now).map(\.number) == [3])
    q.statuses = []
    q.tab = .authored
    q.showDrafts = false
    #expect(ws.reviewItems(q, now: now).map(\.number) == [4])
    #expect(ws.reviewFilterValues().labels == ["perf", "ui"])
    #expect(ws.reviewFilterValues().repositories == ["tangent-dev/tangent", "tangent-dev/web"])
}

/// REV-06: team requests in the list and the badge, or neither.
@MainActor @Test func teamRequestsShowAndCountOnlyWhenWanted() throws {
    let ws = try fixture()
    var q = ReviewQuery()
    q.grouping = .none
    #expect(ws.reviewItems(q, now: now).contains { $0.number == 2 })
    #expect(ws.reviewBadge(now: now) == 2)  // #1 (asked) and #2 (team); #7 snoozed, #3 joined only
    let off = try fixture(settings: ["team_requests": false])
    #expect(!off.reviewItems(q, now: now).contains { $0.number == 2 })
    #expect(off.reviewBadge(now: now) == 1)
    let disabled = try fixture(settings: ["enabled": false])
    #expect(disabled.reviewBadge(now: now) == 0)
}

/// REV-07: snoozed pull requests hide until their time, a comment or a new request.
@MainActor @Test func snoozeHidesAndWakes() throws {
    let ws = try fixture(extra: [pr(10, author: "bo", requested: true, snooze: ("comment", nil)), pr(11, author: "bo", requested: true, snooze: ("rerequest", nil))])
    var q = ReviewQuery()
    q.grouping = .none
    #expect(!ws.reviewItems(q, now: now).contains { [7, 10, 11].contains($0.number) })
    #expect(ws.reviewItems(q, now: Dates.parse("2026-12-09T19:00:00.000Z")!).contains { $0.number == 7 }, "the time passed")
    q.showSnoozed = true
    #expect(ws.reviewItems(q, now: now).filter { [7, 10, 11].contains($0.number) }.count == 3)
    ws.snoozeReview("pr1", .comment, now: now)
    #expect(ws.pullRequests["pr1"]?.snoozeMode == .comment)
    ws.snoozeReview("pr1", nil)
    #expect(ws.pullRequests["pr1"]?.snoozeMode == nil)
    let (mode, until) = SnoozeChoice.hour.resolve(now: now)
    #expect(mode == .time && until == now.addingTimeInterval(3600))
    var utc = Calendar(identifier: .gregorian); utc.timeZone = TimeZone(identifier: "UTC")!
    #expect(SnoozeChoice.tomorrow.resolve(now: now, calendar: utc).1 == Dates.parse("2026-12-10T08:00:00.000Z"))
    #expect(SnoozeChoice.nextWeek.resolve(now: now, calendar: utc).1 == Dates.parse("2026-12-14T08:00:00.000Z"))
    #expect(SnoozeChoice.rerequest.resolve(now: now).0 == .rerequest)
}

/// REV-40: search text, author, reviewer, repository and opened/updated/merged/closed dates.
@MainActor @Test func searchByAuthorReviewerRepositoryAndDates() throws {
    let ws = try fixture()
    var q = ReviewQuery()
    q.grouping = .none
    q.text = "#2"
    #expect(ws.reviewItems(q, now: now).map(\.number) == [2])
    q.text = "web"
    #expect(ws.reviewItems(q, now: now).map(\.number) == [2])
    q.text = ""
    q.authors = ["BO"]
    #expect(ws.reviewItems(q, now: now).map(\.number) == [2, 3])
    q.authors = []
    q.reviewers = ["ada-gh"]
    #expect(ws.reviewItems(q, now: now).map(\.number) == [1, 3])
    q.reviewers = []
    q.repositories = ["tangent-dev/web"]
    #expect(ws.reviewItems(q, now: now).map(\.number) == [2])
    q.repositories = []
    q.dates = [ReviewDateFilter(.updated, from: Dates.parse("2026-12-09T00:00:00.000Z"))]
    #expect(ws.reviewItems(q, now: now).map(\.number) == [1, 2])
    q.tab = .authored
    q.showClosed = true
    q.dates = [ReviewDateFilter(.merged, from: Dates.parse("2026-12-01T00:00:00.000Z"), to: Dates.parse("2026-12-06T00:00:00.000Z"))]
    #expect(ws.reviewItems(q, now: now).map(\.number) == [6])
    q.dates = [ReviewDateFilter(.closed, to: Dates.parse("2026-12-04T00:00:00.000Z"))]
    #expect(ws.reviewItems(q, now: now).isEmpty)
    q.dates = [ReviewDateFilter(.opened, from: Dates.parse("2026-11-30T00:00:00.000Z"))]
    #expect(ws.reviewItems(q, now: now).map(\.number) == [4, 5, 6])
    #expect(q.hasFilters)
}

/// REV-21: GitHub, server and app addresses of a pull request.
@MainActor @Test func pullRequestAddressesParse() throws {
    #expect(ReviewsAPI.parsePullURL(URL(string: "https://github.com/tangent-dev/tangent/pull/41")!)! == ("tangent-dev/tangent", 41))
    #expect(ReviewsAPI.parsePullURL(URL(string: "https://tangent.example.com/tangent-dev/tangent/pull/41/files")!)! == ("tangent-dev/tangent", 41))
    #expect(ReviewsAPI.parsePullURL(URL(string: "tangent://review/tangent-dev/tangent/41")!)! == ("tangent-dev/tangent", 41))
    #expect(ReviewsAPI.parsePullURL(URL(string: "https://github.com/tangent-dev/tangent/issues/41")!) == nil)
    let ws = try fixture()
    #expect(ws.pullRequest(repo: "Tangent-Dev/Tangent", number: 1)?.id == "pr1")
    #expect(ws.pullRequest(repo: "tangent-dev/tangent", number: 8) == nil, "someone else's row")
}

@MainActor @Test func settingsDefaultAndSave() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    #expect(ws.reviewSettings.enabled == false && ws.reviewSettings.teamRequests && ws.reviewSettings.notifyComments == "all")
    ws.setReviewSettings(["enabled": true, "notify_comments": "no_bots"])
    #expect(ws.reviewSettings.enabled && ws.reviewSettings.notifyComments == "no_bots")
    ws.setReviewSettings(["auto_ready": true])
    #expect(ws.reviewSettings.autoReady && ws.reviewSettings.enabled)
    #expect(ws.store.outboxCount() == 2)
}

@Test func candidatesDescribeWorkingHours() throws {
    let json = #"{"candidates":[{"user_id":"u","name":"Ada","login":"ada","working_now":true,"local_time":"16:00","timezone":"Europe/Berlin","requested":false},{"user_id":"v","name":"Bo","login":"bo","working_now":null,"local_time":null,"timezone":null,"requested":true}]}"#
    struct Out: Decodable { var candidates: [ReviewsAPI.Candidate] }
    let c = try JSONDecoder().decode(Out.self, from: Data(json.utf8)).candidates
    #expect(c[0].hoursNote == "16:00 · working hours")
    #expect(c[1].hoursNote == nil && c[1].requested)
}

/// REV-23: review notifications read as what happened on the pull request.
@Test func pullRequestNotificationsReadWell() throws {
    func n(_ kind: String, _ data: Row) -> InboxNotification {
        InboxNotification(row: ["id": "n", "user_id": "u1", "kind": .string(kind), "created_at": "2026-12-09T15:00:00.000Z",
                                "data": .object(data.merging(["repo": "tangent-dev/tangent", "number": 41, "title": "Resume sync"]) { a, _ in a })])!
    }
    #expect(n("pr_review_requested", ["actor": "maya"]).pullRequestSentence == "maya asked for your review")
    #expect(n("pr_review_requested", [:]).pullRequestTitle == "tangent-dev/tangent#41 Resume sync")
    #expect(n("pr_team_review_requested", ["actor": "maya", "team": "core"]).pullRequestSentence == "maya asked core for review")
    #expect(n("pr_comment", ["actor": "bo", "body": "Nice"]).pullRequestSentence == "bo commented: Nice")
    #expect(n("pr_review", ["actor": "bo", "review": "changes_requested"]).pullRequestSentence == "bo requested changes")
    #expect(n("pr_checks", ["failing": ["lint", "test"]]).pullRequestSentence == "Checks failed: lint, test")
    #expect(n("pr_queue", ["queue": "added"]).pullRequestSentence == "Added to the merge queue")
    #expect(NotificationCategory.of(kind: "pr_checks") == "reviews")
    #expect(InboxNotification(row: ["id": "x", "user_id": "u", "kind": "comment"])!.pullRequestTitle == nil)
}
