import Foundation
import Testing
@testable import TangentKit

// Wave 13 fixes whose behaviour changed under an existing API. These compile against the kit
// as it was before the fixes too, which is how their failing lines were found.

/// Diff header lines (rename, similarity, mode, binary) are not comment rows: before the fix
/// they parsed as context lines with line numbers, which a click turned into a thread the
/// server refused.
@Test func diffHeaderLinesAreNotCommentableRows() {
    let diff = """
    diff --git a/old/name.swift b/new/name.swift
    similarity index 92%
    rename from old/name.swift
    rename to new/name.swift
    old mode 100644
    new mode 100755
    index 1111111..2222222
    --- a/old/name.swift
    +++ b/new/name.swift
    @@ -1,3 +1,3 @@
     let a = 1
    --- a comment that starts with dashes
    +let b = 2
    diff --git a/logo.png b/logo.png
    Binary files a/logo.png and b/logo.png differ
    """
    let rows = PRDiffRow.parse(diff)
    let header = rows.filter { $0.text.hasPrefix("rename") || $0.text.hasPrefix("similarity") || $0.text.hasPrefix("old mode") || $0.text.hasPrefix("new mode") || $0.text.hasPrefix("Binary files") }
    #expect(header.count == 6, "the header lines still show")
    #expect(header.allSatisfy { $0.anchor == nil }, "and none takes a comment")  // failed before: rename/mode/binary lines were context rows anchored on RIGHT
    #expect(header.allSatisfy { $0.oldLine == nil && $0.newLine == nil })
    // Inside a hunk, a removed line that starts with "--" is still a removed line.
    let removed = rows.first { $0.text == "--- a comment that starts with dashes" }
    #expect(removed?.anchor?.side == "LEFT")  // failed before: "---" lines were dropped everywhere
    #expect(rows.first { $0.text == "+let b = 2" }?.anchor?.line == 2)
    #expect(rows.first { $0.text == " let a = 1" }?.anchor?.line == 1)
}

/// Agents are drawn in Tangent's palette, never a vendor's brand colour.
@MainActor @Test func agentColoursComeFromTangentsPalette() {
    let brands: Set<String> = ["#D97757", "#10A37F", "#5E6AD2", "#7C5CFF", "#3B82F6"]
    let palette: Set<String> = ["#EB5757", "#F2994A", "#F2C94C", "#4CB782", "#26B5CE", "#4EA7FC", "#BB87FC", "#8A8F98"]
    for agent in PRExtension.knownAgents + ["generic"] {
        let c = PRExtension.Agent(agent: agent, model: nil).color
        #expect(!brands.contains(c.uppercased()), "\(agent) uses a vendor colour")  // failed before: claude #D97757, codex #10A37F, pi #7C5CFF, opencode #3B82F6
        #expect(palette.contains(c.uppercased()), "\(agent): \(c) is not in Tangent's palette")
    }
    #expect(!Workspace.labelColors.filter { $0 != "#5E6AD2" }.isEmpty)
}

/// The server's new soft state: a session that hasn't answered reads "Not responding", and a
/// revived one reads as working again.
@Test func unresponsiveSessionsSayNotRespondingAndRevivedOnesWork() {
    func session(_ fields: Row) -> AgentSession {
        var r: Row = ["id": "s1", "app_user_id": "agent", "issue_id": "i1", "created_at": "2026-12-09T10:00:00.000Z"]
        for (k, v) in fields { r[k] = v }
        return AgentSession(row: r)!
    }
    #expect(session(["status": "unresponsive"]).status.label == "Not responding")  // failed before: an unknown status read as "Starting"
    #expect(!session(["status": "unresponsive"]).status.isEnded)
    #expect(session(["status": "active", "unresponsive_at": "2026-12-09T10:00:10.000Z"]).status.label == "Not responding")
    #expect(session(["status": "pending", "unresponsive_at": "2026-12-09T10:00:10.000Z"]).status.label == "Not responding")
    // Revived: the agent answered, the server set it active again.
    #expect(session(["status": "active"]).status.label == "Working")
    // An ended session stays ended whatever the time says.
    #expect(session(["status": "stale", "ended_at": "2026-12-09T10:30:00.000Z", "unresponsive_at": "2026-12-09T10:00:10.000Z"]).status == .stale)
    #expect(AgentSessionRules.canStop(session(["status": "unresponsive"])))
}
