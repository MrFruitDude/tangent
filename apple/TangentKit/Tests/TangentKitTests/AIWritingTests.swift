import Foundation
import Testing
@testable import TangentKit

// Wave 32 `ai-writing`: PROJ-59, DOC-10, DOC-16, RLS-13 (AIWriting.swift).

@Test func proj59UpdateDraftDecodesWithItsSources() throws {
    let json = """
    {"body": "TNG-1 shipped.", "health": "at_risk", "model": "claude-test", "since": "2026-12-09T10:00:00.000Z", "project": "Search",
     "sources": {"changes": 1, "issues": 3, "messages": 2, "channels": ["#launch"], "problems": []}}
    """
    let d = try JSONDecoder().decode(UpdateDraft.self, from: Data(json.utf8))
    #expect(d.body == "TNG-1 shipped." && d.health == .atRisk && d.sources.channels == ["#launch"])
    #expect(d.sourceLine.hasPrefix("Drafted from 3 issues, 1 project change and 2 messages in #launch since Dec"))
    let none = try JSONDecoder().decode(UpdateDraft.self, from: Data(#"{"body":"x","health":null,"model":"m","since":"2026-12-09T10:00:00Z","sources":{"changes":0,"issues":0,"messages":0,"channels":[],"problems":[]}}"#.utf8))
    #expect(none.health == nil && none.sourceLine.hasPrefix("Drafted from the project's progress since"))
}

@Test func doc10AgentEditMarksTheLinesItWrote() throws {
    let text = "# Launch plan\n\nWe ship on Friday.\n\nRisks are moderate: the vendor may slip.\nOwner: Ada.\n"
    let ns = text as NSString
    let friday = ns.range(of: "on Friday")
    let moderate = ns.range(of: "moderate: the vendor")
    // Two ranges on one line mark it once; ranges on two lines mark both, in order.
    #expect(AgentEditMarks.lines(text, [friday, NSRange(location: friday.location + 3, length: 2)]) == [ns.range(of: "We ship on Friday.")])
    #expect(AgentEditMarks.lines(text, [moderate, friday]) == [ns.range(of: "We ship on Friday."), ns.range(of: "Risks are moderate: the vendor may slip.")])
    // A range across a line break marks both lines; out-of-bounds and empty ranges mark nothing.
    let across = NSRange(location: ns.range(of: "slip.").location, length: 8)
    #expect(AgentEditMarks.lines(text, [across]).count == 2)
    #expect(AgentEditMarks.lines(text, [NSRange(location: 500, length: 3), NSRange(location: 2, length: 0)]).isEmpty)

    let json = """
    {"edits": [{"id": "e1", "document_id": "d1", "requested_by": "u1", "instruction": "Fix the grammar", "revision": 3, "status": "pending", "added": 12, "removed": 4,
                "ranges": [{"start": \(friday.location), "length": \(friday.length)}], "selection": null, "model": "m", "created_at": "2026-12-11T10:00:00Z"},
               {"id": "e2", "document_id": "d1", "requested_by": "u1", "instruction": "Be honest", "revision": 4, "status": "accepted", "added": 1, "removed": 0,
                "ranges": [], "selection": {"start": 35, "length": 14}}]}
    """
    struct Out: Decodable { var edits: [AgentEdit] }
    let edits = try JSONDecoder().decode(Out.self, from: Data(json.utf8)).edits
    #expect(edits[0].nsRanges == [friday] && edits[1].selection == AgentEdit.Range(start: 35, length: 14))
    let marks = AgentEditMarks.marks(text, edits)
    #expect(marks.count == 1 && marks[0].edit.id == "e1" && marks[0].lines == [ns.range(of: "We ship on Friday.")])
    #expect(AgentEditMarks.banner(edits) == "The agent edited this page: “Fix the grammar”")
    #expect(AgentEditMarks.banner([edits[0], edits[0]]) == "The agent made 2 edits to this page")

    // The history names the agent's revision.
    let rev = try JSONDecoder().decode(DocumentRevision.self, from: Data(#"{"revision":3,"at":"2026-12-11T10:00:00Z","actor_id":"tangent-agent","actor_kind":"agent","body":"x","restored_from":null,"first_revision":3,"current":true}"#.utf8))
    #expect(rev.actorKind == .agent)
}

@Test func doc16ImportReportListsWhatDidNotTransfer() throws {
    let json = """
    {"source": "notion", "files": 1,
     "pages": [{"id": "p1", "title": "Product Wiki", "parent_id": null}, {"id": "p2", "title": "Launch Plan", "parent_id": "p1"}, {"id": "p3", "title": "Elsewhere", "parent_id": "outside"}],
     "not_transferred": [{"page": null, "what": "Database “Tasks” (databases don't transfer; its rows aren't pages here)"}, {"page": "Product Wiki", "what": "file “spec.pdf” wasn't in the export"}],
     "moved_up": [{"page": "Footnotes", "what": "moved up from level 6 to level 5"}], "skipped": []}
    """
    let r = try JSONDecoder().decode(DocumentImportReport.self, from: Data(json.utf8))
    #expect(r.summary == "Imported 3 pages and 1 file from Notion")
    #expect(r.gaps.map(\.line) == ["Database “Tasks” (databases don't transfer; its rows aren't pages here)", "Product Wiki: file “spec.pdf” wasn't in the export", "Footnotes: moved up from level 6 to level 5"])
    #expect(r.topPages.map(\.id) == ["p1", "p3"])
    #expect(DocumentImportSource.allCases.map(\.title) == ["Notion", "Confluence", "Google Docs"])
    #expect(DocumentImportDestination.team("t1").json as? [String: String] == ["kind": "team", "id": "t1"])
    #expect(DocumentImportDestination.personal.json as? String == "personal")
}

@Test func rls13PipelinesKeepATemplateAndNotesCarryTheAgentsMark() throws {
    let p = try #require(ReleasePipeline(row: ["id": "p1", "name": "iOS", "type": "scheduled", "notes_template": "## What's new", "ai_notes": true]))
    #expect(p.notesTemplate == "## What's new" && p.aiNotes)
    let plain = try #require(ReleasePipeline(row: ["id": "p2", "name": "Web", "notes_template": ""]))
    #expect(plain.notesTemplate == nil && !plain.aiNotes)
    let note = try #require(ReleaseNote(row: ["id": "n1", "pipeline_id": "p1", "content": "## What's new", "release_ids": ["r1"], "generated": false,
                                              "ai": ["model": "claude-test", "by": "u1", "at": "2026-12-11T10:00:00Z"]]))
    #expect(note.ai?.model == "claude-test" && note.ai?.by == "u1")
    #expect(ReleaseNote(row: ["id": "n2", "pipeline_id": "p1", "ai": .null])?.ai == nil)
    #expect(ReleaseNotesTemplate.fields("  ## Fixed \n") == ["notes_template": .string("## Fixed")])
    #expect(ReleaseNotesTemplate.fields("   ") == ["notes_template": .null])
    #expect(ReleaseNotesTemplate.fields(String(repeating: "x", count: 4_001)) == nil)
    #expect(AIWriting.message(Data(#"{"error":{"message":"guests can't write release notes"}}"#.utf8)) == "guests can't write release notes")
}
