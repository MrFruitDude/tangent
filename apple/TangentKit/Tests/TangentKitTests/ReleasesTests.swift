import Foundation
import Testing
@testable import TangentKit

// RLS-01..RLS-03, RLS-06..RLS-09, RLS-12, RLS-14 and VIEW-59's release grouping
// (`Releases.swift`): pipelines, stages, releases, an issue's releases, release filters,
// grouping and the release column, and the changelog's order.

@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let ts: JSON = "2026-12-01T00:00:00.000Z"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"]],
        "workflow_states": [["id": "s", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 0]],
        "release_pipelines": [
            ["id": "ios", "name": "iOS", "type": "scheduled", "is_production": true, "auto_changelog": true, "team_ids": [], "slug_id": "ios", "created_at": ts],
            ["id": "web", "name": "Web app", "type": "continuous", "is_production": true, "team_ids": [], "slug_id": "web-app", "created_at": ts],
            ["id": "old", "name": "Old", "type": "continuous", "team_ids": [], "deleted_at": "2026-12-05T00:00:00.000Z", "created_at": ts],
        ],
        "release_stages": [
            ["id": "ios-planned", "pipeline_id": "ios", "name": "Planned", "type": "planned", "position": 0, "created_at": ts],
            ["id": "ios-progress", "pipeline_id": "ios", "name": "In progress", "type": "started", "position": 1, "created_at": ts],
            ["id": "ios-freeze", "pipeline_id": "ios", "name": "Code freeze", "type": "started", "position": 1.5, "frozen": true, "created_at": ts],
            ["id": "ios-released", "pipeline_id": "ios", "name": "Released", "type": "completed", "position": 2, "created_at": ts],
            ["id": "ios-canceled", "pipeline_id": "ios", "name": "Canceled", "type": "canceled", "position": 3, "created_at": ts],
            ["id": "web-released", "pipeline_id": "web", "name": "Released", "type": "completed", "position": 2, "created_at": ts],
        ],
        "releases": [
            ["id": "r41", "pipeline_id": "ios", "name": "4.1", "version": "4.1.0", "stage_id": "ios-released", "status": "completed",
             "completed_at": "2026-11-20T00:00:00.000Z", "created_at": "2026-11-01T00:00:00.000Z"],
            ["id": "r42", "pipeline_id": "ios", "name": "4.2", "version": "4.2.0", "stage_id": "ios-freeze", "status": "started",
             "target_date": "2026-12-20", "created_at": "2026-11-21T00:00:00.000Z"],
            ["id": "r43", "pipeline_id": "ios", "name": "4.3", "stage_id": "ios-planned", "status": "planned", "target_date": "2027-01-10", "created_at": ts],
            ["id": "w1", "pipeline_id": "web", "name": "a1b2c3d", "commit_sha": "a1b2c3d4", "stage_id": "web-released", "status": "completed",
             "completed_at": "2026-12-02T00:00:00.000Z", "created_at": "2026-12-02T00:00:00.000Z"],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Crash on launch", "state_id": "s", "sort_order": 3, "created_at": ts],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Typo", "state_id": "s", "sort_order": 2, "created_at": ts],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Not shipped", "state_id": "s", "sort_order": 1, "created_at": ts],
        ],
        "issue_releases": [
            ["id": "l1", "issue_id": "i1", "release_id": "r41", "source": "sync", "created_at": ts],
            ["id": "l2", "issue_id": "i1", "release_id": "w1", "source": "sync", "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "l3", "issue_id": "i2", "release_id": "r42", "source": "manual", "created_at": ts],
        ],
        "release_notes": [
            ["id": "n41", "pipeline_id": "ios", "content": "Faster launch.", "release_ids": ["r41"], "generated": true, "created_at": "2026-11-20T00:00:00.000Z"],
            ["id": "n40", "pipeline_id": "ios", "title": "Autumn", "content": "Older.", "release_ids": [], "created_at": "2026-10-01T00:00:00.000Z"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func pipelinesStagesAndReleasesDecodeAndOrder() throws {
    let ws = try fixture()
    #expect(ws.activePipelines.map(\.name) == ["iOS", "Web app"])
    #expect(ws.deletedPipelines.map(\.id) == ["old"])
    #expect(ws.releasePipelines["ios"]?.type == .scheduled)
    #expect(ws.releasePipelines["web"]?.type == .continuous)
    #expect(ws.stages(of: "ios").map(\.name) == ["Planned", "In progress", "Code freeze", "Released", "Canceled"])
    // Open releases first, soonest target first; shipped ones after, newest first.
    #expect(ws.releases(in: "ios").map(\.name) == ["4.2", "4.3", "4.1"])
    #expect(ws.releaseStatus(ws.releases["r42"]!) == .started)
    #expect(ws.releases["w1"]?.commitSha == "a1b2c3d4")
    #expect(ws.issues(inRelease: "r41").map(\.id) == ["i1"])
    // An issue's releases, newest first; its chip names the latest one.
    #expect(ws.releases(ofIssue: "i1").map(\.id) == ["w1", "r41"])
    #expect(ws.releaseChip("i1") == "a1b2c3d")
    #expect(ws.releaseChip("i3") == nil)
}

@MainActor @Test func freezingFollowsTheServersRules() throws {
    let ws = try fixture()
    // Only started stages freeze, and one started stage stays open.
    #expect(ws.canFreeze("ios-planned") == false)
    #expect(ws.canFreeze("ios-progress") == false, "the only other started stage is frozen already")
    #expect(ws.canUnfreeze("ios-freeze"))
    #expect(ws.canAddStage(to: "ios"))
    #expect(ws.canAddStage(to: "web") == false, "continuous pipelines keep their stages")
}

@MainActor @Test func issueFiltersNarrowByReleasePipelineAndStage() throws {
    let ws = try fixture()
    func ids(_ c: FilterCondition) -> [String] {
        ws.sections(IssueFilter(), view: ViewFilter(conditions: [c]), display: DisplayOptions(grouping: .none)).flatMap(\.issues).map(\.id).sorted()
    }
    #expect(ids(FilterCondition(.release, .in, ["r42"])) == ["i2"])
    #expect(ids(FilterCondition(.releasePipeline, .in, ["web"])) == ["i1"])
    #expect(ids(FilterCondition(.releasePipeline, .in, ["ios"])) == ["i1", "i2"])
    #expect(ids(FilterCondition(.releaseStage, .in, ["ios-freeze"])) == ["i2"])
    #expect(ids(FilterCondition(.release, .empty)) == ["i3"])
    #expect(ids(FilterCondition(.release, .notIn, ["r41"])) == ["i2", "i3"])
    #expect(FilterCondition.Field.release.isMultiValue)
    // The filter's JSON names match the server's (`viewfilter.rs`).
    #expect(FilterCondition.Field.releasePipeline.rawValue == "releasePipeline")
    #expect(FilterCondition.Field.releaseStage.rawValue == "releaseStage")
}

@MainActor @Test func groupingByReleaseUsesTheLatestReleaseAndNoReleaseLast() throws {
    let ws = try fixture()
    #expect(IssueGrouping.available.contains(.release))
    let sections = ws.sections(IssueFilter(), display: DisplayOptions(grouping: .release))
    #expect(sections.map(\.title) == ["iOS · 4.2", "Web app · a1b2c3d", "No release"])
    #expect(sections.map { $0.issues.map(\.id) } == [["i2"], ["i1"], ["i3"]])
    #expect(sections.first?.value == .release("r42"))
    // A list column shows the release.
    #expect(DisplayField.allCases.contains(.release))
    #expect(DisplayField.release.title == "Release")
}

@MainActor @Test func theChangelogListsNotesByTheirNewestRelease() throws {
    let ws = try fixture()
    #expect(ws.changelog(of: "ios").map(\.id) == ["n41", "n40"])
    #expect(ws.noteTitle(ws.releaseNotes["n41"]!) == "4.1", "untitled notes are named after their releases")
    #expect(ws.noteTitle(ws.releaseNotes["n40"]!) == "Autumn")
    #expect(ws.notes(ofRelease: "r41").map(\.id) == ["n41"])
}

@MainActor @Test func writesQueueTheRightMutations() throws {
    let ws = try fixture()
    let p = ws.createPipeline(name: "Android", type: .scheduled)
    #expect(ws.releasePipelines[p]?.type == .scheduled)
    let r = ws.createRelease(pipeline: "ios", name: "4.4", version: "4.4.0", commitSha: "beef")
    #expect(ws.releases[r]?.version == "4.4.0")
    ws.addIssues(["i3"], toRelease: r)
    #expect(ws.releases(ofIssue: "i3").map(\.id) == [r])
    ws.addIssues(["i3"], toRelease: r)
    #expect(ws.issueReleases.values.filter { $0.issueId == "i3" }.count == 1, "never twice")
    ws.removeIssue("i3", fromRelease: r)
    #expect(ws.releases(ofIssue: "i3").isEmpty)
    ws.deletePipeline("web")
    #expect(ws.releasePipelines["web"]?.deletedAt != nil)
    #expect(ws.activePipelines.map(\.id).contains("web") == false)
    ws.restorePipeline("web")
    #expect(ws.releasePipelines["web"]?.deletedAt == nil)
    let n = ws.createNote(pipeline: "ios", title: nil, content: "Hello", releaseIds: [r])
    #expect(ws.releaseNotes[n]?.releaseIds == [r])
    let outbox = ws.store.outbox().map { "\($0.entity) \($0.kind)" }
    #expect(outbox.contains("release_pipelines create") && outbox.contains("issue_releases delete") && outbox.contains("release_notes create"))
}

@Test @MainActor func generatedNotesListTheIssuesTheServerSentMeAndSkipUnknownOnes() throws {
    let ws = try fixture()
    let row: Row = ["id": "n1", "pipeline_id": "ios", "content": "4.1 shipped.", "release_ids": ["r41"], "generated": true,
                    "issues": [["id": "i2", "team_id": "t1"], ["id": "gone", "team_id": "t1"], ["id": "i1", "team_id": "t1"]],
                    "created_at": "2026-12-01T00:00:00.000Z"]
    let note = try #require(ReleaseNote(row: row))
    #expect(note.issueIds == ["i2", "gone", "i1"])
    #expect(ws.noteIssues(note).map(\.id) == ["i2", "i1"])
}
