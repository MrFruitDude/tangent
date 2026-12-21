import Foundation
import Testing
@testable import TangentKit

@Suite @MainActor
struct ArchiveReaderTests {
    let reference: Row = ["id": "i", "team_id": "t", "title": "Cold storage", "number": 9, "state_id": "done",
                          "estimate": 5, "previous_identifiers": ["OLD-23"], "archived_at": "2026-12-01T00:00:00Z",
                          "updated_at": "2026-12-01T00:00:00Z", "archive_ref": true]
    var full: Row {
        var row = reference
        row.removeValue(forKey: "archive_ref")
        row["description"] = "Runners are caching the résumé"
        return row
    }

    func workspace() throws -> Workspace {
        let ws = Workspace(store: try LocalStore.inMemory())
        ws.replaceAll(entities: ["teams": [["id": "t", "name":"Team", "key":"TST"]],
                                 "workflow_states": [["id":"done","team_id":"t","name":"Done","type":"completed"]],
                                 "issues": [reference]], seq: 10)
        ws.resetSeqCache()
        return ws
    }

    @Test func reportsAndLinksWorkWithoutBodiesAndConcurrentReadersShareOne() throws {
        let ws = try workspace()
        #expect(ws.issue(forKey: "TST-9")?.id == "i")
        #expect(ws.issue(forKey: "OLD-23")?.id == "i")
        #expect(ws.archivedIssues(team: "t").map(\.id) == ["i"])
        var spec = InsightSpec()
        let base = IssueFilter(teamId: "t")
        #expect(ws.insightIssues(base, view: .init(), spec: spec).isEmpty)
        spec.includeArchived = true
        #expect(ws.insightIssues(base, view: .init(), spec: spec).first?.estimate == 5)
        let a = UUID(), b = UUID()
        #expect(ws.retainArchive(["i"], reader: a) == ["i"])
        #expect(ws.showArchive([full], reader: a) == 1)
        #expect(ws.retainArchive(["i"], reader: b).isEmpty)
        #expect(ws.searchIssues("cold cache resume").hits.first?.issue.id == "i")
        ws.releaseArchive(reader: a)
        #expect(ws.issues["i"]?.description == full["description"]?.string)
        #expect(ws.store.row(entity: "issues", id: "i")?["description"] == nil)
        #expect(Workspace(store: ws.store).issues["i"]?.isArchiveReference == true)
        ws.releaseArchive(reader: b)
        #expect(ws.issues["i"]?.isArchiveReference == true)
        #expect(ws.issues["i"]?.description == "")
        #expect(ws.searchIssues("resume").hits.isEmpty)
        #expect(ws.pendingCount == 0 && ws.lastSeq == 10)
    }

    @Test func responsesCannotResurrectLostAccessOrOverrideNewerVersions() throws {
        let ws = try workspace()
        let owner = UUID()
        var wrongTeam = full
        wrongTeam["team_id"] = "outside"
        #expect(ws.showArchive([wrongTeam], reader: owner) == 0)
        var newer = reference
        newer["updated_at"] = "2026-12-02T00:00:00Z"
        ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i", kind: "upsert", data: newer)])
        #expect(ws.showArchive([full], reader: owner) == 0)
        ws.apply(ops: [Op(seq: 12, entity: "issues", id: "i", kind: "delete", data: nil)])
        #expect(ws.showArchive([full], reader: owner) == 0)
        ws.releaseArchive(reader: owner)
        #expect(ws.issues["i"] == nil)
    }

    @Test func coldRestoreWaitsForContentAndWarmRestoreKeepsIt() throws {
        let ws = try workspace()
        ws.unarchiveIssues(["i"])
        #expect(ws.pendingCount == 1 && ws.issues["i"]?.archivedAt != nil)
        ws.store.clearOutbox()
        var restored = full
        restored["archived_at"] = .null
        ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i", kind: "upsert", data: restored)])
        #expect(ws.showArchive([full], reader: UUID()) == 0)
        #expect(ws.issues["i"]?.description == full["description"]?.string)
        #expect(ws.issues["i"]?.archivedAt == nil)
        let warm = try workspace(), owner = UUID()
        warm.showArchive([full], reader: owner)
        warm.unarchiveIssues(["i"])
        warm.releaseArchive(reader: owner)
        #expect(warm.issues["i"]?.archivedAt == nil)
        #expect(warm.issues["i"]?.description == full["description"]?.string)
        #expect(warm.store.row(entity: "issues", id: "i")?["description"] == nil)
    }

    @Test func extendingTheVisiblePageRetainsExistingReaders() throws {
        let ws = try workspace(), reader = UUID()
        var second = reference
        second["id"] = "second"
        ws.apply(ops: [Op(seq: 11, entity: "issues", id: "second", kind: "upsert", data: second)])
        ws.showArchive([full], reader: reader)
        #expect(ws.retainArchive(["i", "second"], reader: reader) == ["second"])
        #expect(ws.issues["i"]?.description == full["description"]?.string)
        #expect(ws.retainArchive(["second"], reader: reader) == ["second"])
        #expect(ws.issues["i"]?.isArchiveReference == true)
    }

    @Test func acknowledgmentAfterSocketRetiresTheOptimisticTimestamp() throws {
        let ws = try workspace(), reader = UUID()
        var active = full
        active["archived_at"] = .null
        ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i", kind: "upsert", data: active)])
        ws.archiveIssues(["i"])
        let op = Op(seq: 12, entity: "issues", id: "i", kind: "upsert", data: reference)
        ws.apply(ops: [op])
        let prior = ws.archiveRevision
        ws.store.clearOutbox()
        ws.apply(ops: [op], advance: false, acknowledged: ["issues/i"])
        #expect(ws.archiveRevision > prior)
        #expect(ws.showArchive([full], reader: reader) == 1)
        #expect(ws.issues["i"]?.description == full["description"]?.string)
    }

    @Test func prefixCandidatesIncludeStemsPhrasesAndAccents() {
        #expect(SyncEngine.archivePrefixes("the caches running retries \"brown fox\" résumé") == ["brown","cach","resum","retr","run"])
    }
}
