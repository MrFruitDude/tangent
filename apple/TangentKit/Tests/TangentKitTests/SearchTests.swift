import Foundation
import Testing
@testable import TangentKit

/// Issue search: identifier shorthand, full text, phrases and stems, stop words, state-aware
/// ranking, sorting, the 500 cap, highlight ranges, filters, recents and the quick switcher.
@MainActor
private func searchFixture(store: LocalStore? = nil) throws -> Workspace {
    let ws = Workspace(store: try store ?? LocalStore.inMemory())
    func issue(_ id: String, _ n: Int, _ title: String, _ state: String, desc: String = "", updated: String, created: String = "2026-11-01T00:00:00Z",
               archived: String? = nil, labels: [String] = [], assignee: String? = nil) -> Row {
        var r: Row = ["id": .string(id), "team_id": "t1", "number": .number(Double(n)), "title": .string(title), "state_id": .string(state),
                      "description": .string(desc), "priority": 0, "sort_order": .number(Double(n)), "label_ids": .array(labels.map(JSON.string)),
                      "created_at": .string(created), "updated_at": .string(updated)]
        if let archived { r["archived_at"] = .string(archived) }
        if let assignee { r["assignee_id"] = .string(assignee) }
        return r
    }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Jonas Weber"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 20]],
        "labels": [["id": "bug", "team_id": nil, "name": "Bug", "color": "#EB5757"]],
        "workflow_states": [
            ["id": "s-tri", "team_id": "t1", "name": "Triage", "type": "triage", "position": 0],
            ["id": "s-back", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
            ["id": "s-can", "team_id": "t1", "name": "Canceled", "type": "canceled", "position": 6],
        ],
        "issues": [
            // Same word in every state; newest update on the closed ones so recency alone would put them first.
            issue("done", 1, "Crash on launch", "s-done", updated: "2026-12-07T00:00:00Z"),
            issue("back", 2, "Crash in settings", "s-back", updated: "2026-12-06T00:00:00Z"),
            issue("prog", 3, "Crash when syncing", "s-prog", updated: "2026-12-01T00:00:00Z"),
            issue("todo", 4, "Crash after login", "s-todo", updated: "2026-12-02T00:00:00Z"),
            issue("can", 5, "Crash report form", "s-can", updated: "2026-12-08T00:00:00Z"),
            issue("arch", 6, "Crash in old exporter", "s-prog", updated: "2026-12-08T00:00:00Z", archived: "2026-12-08T00:00:00Z"),
            // Full text: only the description or a comment says it.
            issue("desc", 7, "Slow startup", "s-todo", desc: "Profiling shows the websocket handshake waits on DNS.", updated: "2026-11-20T00:00:00Z"),
            issue("cmt", 8, "Flaky test", "s-todo", updated: "2026-11-21T00:00:00Z"),
            issue("phrase", 9, "Exporting the board view", "s-todo", updated: "2026-11-22T00:00:00Z", created: "2026-11-30T00:00:00Z"),
            issue("phrase2", 10, "Board exports view", "s-todo", updated: "2026-11-23T00:00:00Z", created: "2026-11-02T00:00:00Z"),
            issue("lab", 11, "Wrong colour", "s-todo", updated: "2026-11-24T00:00:00Z", labels: ["bug"], assignee: "u1"),
            issue("t12", 12, "Twelve", "s-todo", updated: "2026-11-25T00:00:00Z"),
        ],
        "comments": [
            ["id": "c1", "issue_id": "cmt", "user_id": "u1", "body": "It fails on the retry path under load.", "created_at": "2026-11-21T01:00:00Z"],
        ],
    ], seq: 1)
    return ws
}

@MainActor
@Test func searchFindsIdentifierByLooseShorthand() throws {
    let ws = try searchFixture()
    for q in ["TNG-12", "tng-12", "tng12", "TNG12", "Tng 12"] {
        #expect(ws.searchIssues(q).hits.first?.issue.id == "t12", "\(q)")
        #expect(ws.searchIssues(q).hits.first?.tier == .identifier)
        #expect(ws.issue(forKey: q)?.id == "t12")
    }
    // "tng1" lists TNG-1 first, then TNG-10, TNG-11, TNG-12.
    let ones = ws.searchIssues("tng1").hits.map(\.issue.number)
    #expect(ones.first == 1)
    #expect(Set(ones) == [1, 10, 11, 12])
    #expect(ws.issue(forKey: "xyz-12") == nil)
    #expect(ws.issue(forKey: "tng-99") == nil)
}

@MainActor
@Test func searchMatchesDescriptionsAndComments() throws {
    let ws = try searchFixture()
    #expect(ws.searchIssues("websocket handshake").hits.map(\.issue.id) == ["desc"])
    #expect(ws.searchIssues("retry").hits.map(\.issue.id) == ["cmt"])
    let hit = try #require(ws.searchIssues("retry").hits.first)
    #expect(hit.tier == .content)
    #expect(hit.snippet?.source == .comment)
    #expect(hit.snippet.map { ($0.text as NSString).substring(with: $0.ranges[0]) } == "retry")
    // A new comment is found as soon as it lands in the replica.
    ws.addComment(issueId: "lab", body: "Seen with the high contrast theme")
    #expect(ws.searchIssues("contrast").hits.map(\.issue.id) == ["lab"])
    // Every word must match somewhere: title + description together count.
    #expect(ws.searchIssues("slow dns").hits.map(\.issue.id) == ["desc"])
    #expect(ws.searchIssues("slow retry").hits.isEmpty)
    // Label names are searchable too.
    #expect(ws.searchIssues("bug").hits.map(\.issue.id) == ["lab"])
}

@MainActor
@Test func quotedPhrasesMatchExactlyAndUnquotedWordsStem() throws {
    let ws = try searchFixture()
    // Unquoted: "export" finds "Exporting" and "exports" and "exporter"; order doesn't matter.
    #expect(Set(ws.searchIssues("export board").hits.map(\.issue.id)) == ["phrase", "phrase2"])
    #expect(Set(ws.searchIssues("crashes").hits.map(\.issue.id)) == ["done", "back", "prog", "todo", "can", "arch"])
    #expect(ws.searchIssues("syncs").hits.map(\.issue.id) == ["prog"], "plural finds -ing form")
    // Quoted: only those words, in that order.
    #expect(ws.searchIssues("\"board view\"").hits.map(\.issue.id) == ["phrase"])
    #expect(ws.searchIssues("\"exports view\"").hits.map(\.issue.id) == ["phrase2"])
    #expect(ws.searchIssues("\"export\"").hits.isEmpty, "a quoted word is not stemmed")
    #expect(ws.searchIssues("\"the board\"").hits.map(\.issue.id) == ["phrase"], "quotes keep filler words")
    #expect(Stemmer.stem("crashes") == Stemmer.stem("crash"))
    #expect(Stemmer.stem("syncing") == Stemmer.stem("syncs"))
    #expect(Stemmer.stem("running") == "run")
    #expect(Stemmer.stem("caching") == Stemmer.stem("cached"))
}

@MainActor
@Test func stopWordsAreIgnoredUnlessQuoted() throws {
    let ws = try searchFixture()
    let q = SearchQuery("the crash and the settings")
    #expect(q.terms == ["crash", "settings"])
    #expect(ws.searchIssues("the crash in the settings").hits.map(\.issue.id) == ["back"])
    #expect(SearchQuery("\"in the settings\"").phrases == [["in", "the", "settings"]])
    #expect(ws.searchIssues("\"in the settings\"").hits.isEmpty, "the title says “in settings”")
    #expect(ws.searchIssues("\"in settings\"").hits.map(\.issue.id) == ["back"])
    // A query of only filler words still searches.
    #expect(SearchQuery("the").terms == ["the"])
}

@MainActor
@Test func searchRanksStartedThenUnstartedBacklogClosedArchived() throws {
    let ws = try searchFixture()
    #expect(ws.searchIssues("crash").hits.map(\.issue.id) == ["prog", "todo", "back", "done", "can", "arch"])
    // Title matches beat description-only matches regardless of state.
    ws.updateIssues(["desc"], ["description": "Crash dump attached.", "state_id": "s-prog"])
    #expect(ws.searchIssues("crash").hits.last?.issue.id == "desc")
}

@MainActor
@Test func searchSortsByRelevanceUpdatedOrCreated() throws {
    let ws = try searchFixture()
    #expect(Set(ws.searchIssues("crash", sort: .updated).hits.map(\.issue.id).prefix(2)) == ["can", "arch"])
    #expect(ws.searchIssues("crash", sort: .updated).hits.map(\.issue.id).suffix(4) == ["done", "back", "todo", "prog"])
    #expect(ws.searchIssues("board", sort: .created).hits.map(\.issue.id) == ["phrase", "phrase2"])
    #expect(ws.searchIssues("board", sort: .relevance).hits.map(\.issue.id) == ["phrase2", "phrase"], "same tier and state: newest update first")
    #expect(SearchSort.allCases.map(\.title) == ["Best match", "Last updated", "Newest"])
}

@MainActor
@Test func searchStopsAtFiveHundredResults() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    var issues: [Row] = []
    for i in 1...620 {
        issues.append(["id": .string("i\(i)"), "team_id": "t1", "number": .number(Double(i)), "title": .string("Widget \(i)"), "state_id": "s1",
                       "priority": 0, "sort_order": .number(Double(i)), "label_ids": []])
    }
    ws.replaceAll(entities: ["teams": [["id": "t1", "key": "TNG", "name": "Core"]],
                             "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
                             "issues": issues], seq: 1)
    let r = ws.searchIssues("widget")
    #expect(r.hits.count == 500)
    #expect(r.total == 620)
    #expect(r.capped)
    #expect(Workspace.searchCap == 500)
    #expect(ws.search("widget", limit: 9999).count == 500, "the cap holds whatever the caller asks")
}

@MainActor
@Test func searchReturnsTitleHighlightRanges() throws {
    let ws = try searchFixture()
    func marked(_ q: String, _ id: String) -> [String] {
        guard let h = ws.searchIssues(q).hits.first(where: { $0.issue.id == id }) else { return [] }
        return h.titleRanges.map { (h.issue.title as NSString).substring(with: $0) }
    }
    #expect(marked("crash sync", "prog") == ["Crash", "sync"], "a word the query starts: the typed part")
    #expect(marked("crashes", "prog") == ["Crash"], "same stem: the whole word")
    #expect(marked("cra", "prog") == ["Cra"], "a typed prefix highlights only what was typed")
    #expect(marked("\"board view\"", "phrase") == ["board view"])
    #expect(marked("the board", "phrase") == ["board"], "stop words are not highlighted")
    #expect(ws.searchIssues("tng-3").hits.first?.titleRanges == [], "an identifier hit has no title highlight")
    #expect(Workspace.merge([NSRange(location: 0, length: 3), NSRange(location: 2, length: 4), NSRange(location: 9, length: 1)])
            == [NSRange(location: 0, length: 6), NSRange(location: 9, length: 1)])
}

@MainActor
@Test func searchAppliesFilterConditions() throws {
    let ws = try searchFixture()
    let mine = ViewFilter(conditions: [FilterCondition(.assignee, .in, ["u1"])])
    #expect(ws.searchIssues("wrong", filter: mine).hits.map(\.issue.id) == ["lab"])
    #expect(ws.searchIssues("crash", filter: mine).hits.isEmpty)
    let started = ViewFilter(conditions: [FilterCondition(.statusType, .in, ["started"])])
    #expect(ws.searchIssues("crash", filter: started).hits.map(\.issue.id) == ["prog", "arch"])
    // Filters alone (an @ token with no words) list what they match.
    #expect(ws.searchIssues("", filter: mine).hits.map(\.issue.id) == ["lab"])
    #expect(ws.searchIssues("").hits.isEmpty)
    // The "@…" being typed is not searched for.
    #expect(SearchText.mention(in: "crash @ma") == "ma")
    #expect(SearchText.mention(in: "crash @") == "")
    #expect(SearchText.mention(in: "mail@host") == nil)
    #expect(SearchText.mention(in: "@ma crash") == nil)
    #expect(SearchText.withoutMention("crash @ma") == "crash")
}

@MainActor
@Test func recentsArePerDeviceAndSurviveRelaunch() throws {
    let path = FileManager.default.temporaryDirectory.appendingPathComponent("tangent-recents-\(UUID()).db").path
    defer { try? FileManager.default.removeItem(atPath: path) }
    do {
        let ws = try searchFixture(store: try LocalStore(path: path))
        ws.recents.recordSearch("crash")
        ws.recents.recordSearch("board")
        ws.recents.recordSearch("Crash")
        ws.recents.recordSearch("  ")
        #expect(ws.recents.searches == ["Crash", "board"], "newest first, no duplicates or blanks")
        for id in ["done", "prog", "done"] { ws.recents.recordView(id) }
        #expect(ws.recents.issueIds == ["done", "prog"])
        for i in 0..<30 { ws.recents.recordSearch("q\(i)") }
        #expect(ws.recents.searches.count == SearchRecents.maxSearches)
        #expect(ws.pendingCount == 0, "recents never enter the outbox")
    }
    let reopened = Workspace(store: try LocalStore(path: path))
    #expect(reopened.recents.issueIds == ["done", "prog"])
    #expect(reopened.recents.searches.first == "q29")
    // A bootstrap from the server replaces records, not this device's recents.
    reopened.replaceAll(entities: [:], seq: 2)
    #expect(reopened.recents.issueIds == ["done", "prog"])
    #expect(reopened.recentIssues().isEmpty, "issues that no longer exist are skipped")
}

@MainActor
@Test func recentlyViewedNamesWhatIsStillThere() throws {
    #expect(RecentPlace(text: "cycle:c1") == RecentPlace(.cycle, "c1"))
    #expect(RecentPlace(text: "cycle:") == nil && RecentPlace(text: "planet:x") == nil)
    let ws = try searchFixture()
    let team = try #require(ws.sortedTeams.first), issue = try #require(ws.issues["lab"])
    ws.recents.recordView("lab")
    ws.recents.record(RecentPlace(.team, team.id))
    ws.recents.record(RecentPlace(.project, "gone"))
    ws.recents.record(RecentPlace(.team, team.id))
    #expect(ws.recentRows().map(\.tag) == ["Team", ws.identifier(issue)], "newest first, once each, nothing deleted")
    #expect(ws.recentRows().map(\.title) == [team.name, issue.title])
    #expect(ws.recentRows(limit: 1).count == 1)
    for i in 0..<60 { ws.recents.record(RecentPlace(.document, "d\(i)")) }
    #expect(ws.recents.places.count == SearchRecents.maxPlaces)
}

@MainActor
@Test func quickSwitcherListsRecentsThenMatchesPartialTitleWords() throws {
    let ws = try searchFixture()
    ws.recents.recordView("lab")
    ws.recents.recordView("back")
    #expect(ws.switcherIssues("").map(\.id) == ["back", "lab"], "recently viewed first when nothing is typed")
    #expect(ws.switcherIssues("tng12").first?.id == "t12")
    #expect(ws.switcherIssues("TNG-7").first?.id == "desc")
    // Partial words: "cra set" finds "Crash in settings".
    #expect(ws.switcherIssues("cra set").map(\.id) == ["back"])
    // Recent issues come first among equal matches.
    #expect(ws.switcherIssues("crash").first?.id == "back")
    // Title and key only: description and comment words do not match.
    #expect(ws.switcherIssues("websocket").isEmpty)
    #expect(ws.switcherIssues("retry").isEmpty)
}

@MainActor
@Test func searchIndexKeepsUpWithEditsAndDeletes() throws {
    let ws = try searchFixture()
    #expect(ws.searchIssues("twelve").hits.map(\.issue.id) == ["t12"])
    ws.updateIssues(["t12"], ["title": "Dozen"])
    #expect(ws.searchIssues("twelve").hits.isEmpty)
    #expect(ws.searchIssues("dozen").hits.map(\.issue.id) == ["t12"])
    ws.deleteIssues(["t12"])
    #expect(ws.searchIssues("dozen").hits.isEmpty)
    ws.apply(ops: [Op(seq: 5, entity: "issues", id: "new", kind: "upsert",
                      data: ["id": "new", "team_id": "t1", "number": 13, "title": "Gamma ray", "state_id": "s-todo", "description": "Quasar"])])
    #expect(ws.searchIssues("quasar").hits.map(\.issue.id) == ["new"])
}

/// Search over 10,000 issues with descriptions and comments: building the index once, then
/// each query, must stay interactive.
@MainActor
@Test func searchIsFastAtTenThousandIssues() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    let words = ["sync", "board", "inbox", "crash", "export", "login", "cache", "render", "layout", "keyboard", "palette", "cycle",
                 "project", "label", "filter", "speed", "upload", "theme", "search", "token", "webhook", "replica", "outbox", "schema"]
    var issues: [Row] = [], comments: [Row] = []
    // A fixed pseudo-random sequence, so every run indexes the same text.
    var seed: UInt64 = 42
    func next() -> Int { seed = seed &* 6364136223846793005 &+ 1442695040888963407; return Int(seed >> 33) }
    let states = ["s1", "s2", "s3", "s4"]
    for i in 1...10_000 {
        let t = (0..<5).map { _ in words[next() % words.count] }.joined(separator: " ")
        let d = (0..<30).map { _ in words[next() % words.count] }.joined(separator: " ")
        issues.append(["id": .string("i\(i)"), "team_id": "t1", "number": .number(Double(i)), "title": .string(t), "description": .string(d),
                       "state_id": .string(states[i % 4]), "priority": 0, "sort_order": .number(Double(i)), "label_ids": [],
                       "updated_at": .string("2026-11-\(10 + i % 18)T00:00:00Z")])
        if i % 3 == 0 { comments.append(["id": .string("c\(i)"), "issue_id": .string("i\(i)"), "body": .string("needs a speedy fix for the inbox"), "created_at": "2026-11-01T00:00:00Z"]) }
    }
    ws.replaceAll(entities: ["teams": [["id": "t1", "key": "TNG", "name": "Core"]],
                             "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
                                                 ["id": "s2", "team_id": "t1", "name": "Doing", "type": "started", "position": 2],
                                                 ["id": "s3", "team_id": "t1", "name": "Later", "type": "backlog", "position": 0],
                                                 ["id": "s4", "team_id": "t1", "name": "Done", "type": "completed", "position": 3]],
                             "issues": issues, "comments": comments], seq: 1)
    let clock = ContinuousClock()
    let build = clock.measure { _ = ws.searchIssues("sync") }
    var query = Duration.zero
    for q in ["speed up inbox", "\"board export\"", "tng-4242", "crashing renders", "keyb"] {
        let d = clock.measure { _ = ws.searchIssues(q) }
        print("PERF query \(q): \(d)")
        query = max(query, d)
    }
    // After one edit only that issue is indexed again.
    ws.updateIssues(["i5"], ["title": "Zebra crossing"])
    let after = clock.measure { #expect(ws.searchIssues("zebra").hits.map(\.issue.id) == ["i5"]) }
    print("PERF search index build (10k issues): \(build)  slowest query: \(query)  query after one edit: \(after)")
    // Debug build, sharing the machine with the rest of the suite: generous bounds that still
    // catch a slide back to scanning every issue's text per query.
    // `performanceAtScale` times the real replica.
    #expect(build < .seconds(10))
    #expect(query < .seconds(1))
    #expect(after < .milliseconds(500))
}
