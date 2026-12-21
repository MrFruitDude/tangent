import Foundation
import Testing
@testable import TangentKit

/// A team with a cycle, a project in an initiative, labels, a parent and child, a thread with a
/// reply and an inline comment, and a page with comments, as the server sends them.
@MainActor
private func fixture(issueCount: Int = 0) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let stamp: JSON = "2026-12-01T12:00:00.000Z"
    var issues: [Row] = [
        ["id": "i1", "team_id": "t1", "number": 1, "title": "Crash on \"save\", then quit", "state_id": "s2", "priority": 2, "label_ids": ["l2", "l1"],
         "sort_order": 1, "description": "Steps:\n1. open\n2. save", "creator_id": "u2", "assignee_id": "u1", "estimate": 3,
         "project_id": "p1", "milestone_id": "m1", "cycle_id": "c1", "due_date": "2026-12-20",
         "created_at": stamp, "updated_at": "2026-12-02T09:30:00.000Z", "started_at": "2026-12-02T09:30:00.000Z",
         "sla_started_at": stamp, "sla_breaches_at": "2026-12-03T12:00:00.000Z", "sla_high_risk_at": "2026-12-03T00:00:00.000Z",
         "sla_medium_risk_at": "2026-12-02T12:00:00.000Z"],
        ["id": "i2", "team_id": "t1", "number": 2, "title": "=SUM(A1)", "state_id": "s1", "priority": 0, "label_ids": [], "sort_order": 2,
         "description": "", "creator_id": "u1", "parent_id": "i1", "created_at": stamp, "updated_at": stamp],
    ]
    for n in 0..<issueCount {
        issues.append(["id": .string("x\(n)"), "team_id": "t1", "number": .number(Double(100 + n)), "title": .string("Bulk \(n)"), "state_id": "s1",
                       "priority": 0, "label_ids": [], "sort_order": .number(Double(10 + n)), "description": "", "created_at": stamp, "updated_at": stamp])
    }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true],
                  ["id": "u3", "name": "Gil Guest", "role": "guest", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]],
        "team_members": [["id": "tm1", "team_id": "t1", "user_id": "u1"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
                            ["id": "s2", "team_id": "t1", "name": "In Progress", "type": "started", "position": 2]],
        "labels": [["id": "l1", "team_id": "t1", "name": "bug", "color": "#f00"], ["id": "l2", "team_id": "t1", "name": "Area: sync", "color": "#0f0"]],
        "cycles": [["id": "c1", "team_id": "t1", "number": 4, "name": "Polish", "starts_at": "2026-11-30T00:00:00.000Z", "ends_at": "2026-12-14T00:00:00.000Z",
                    "created_at": stamp]],
        "projects": [["id": "p1", "name": "Offline mode", "description": "Work without a network", "status": "started", "lead_id": "u2",
                      "team_ids": ["t1"], "member_ids": ["u1", "u2"], "creator_id": "u1", "start_date": "2026-11-01", "target_date": "2027-01-31",
                      "sort_order": 1, "created_at": stamp, "updated_at": stamp],
                     ["id": "p2", "name": "Billing, v2", "description": "", "status": "completed", "team_ids": ["t1"], "sort_order": 2,
                      "created_at": stamp, "updated_at": stamp, "completed_at": "2026-12-05T00:00:00.000Z"]],
        "milestones": [["id": "m1", "project_id": "p1", "name": "Beta", "sort_order": 1, "created_at": stamp]],
        "initiatives": [["id": "n1", "name": "Ship 2.0", "description": "The big release", "number": 1, "identifier": "I-1", "status": "active",
                         "priority": 1, "owner_id": "u2", "creator_id": "u1", "target_date": "2027-03-31", "sort_order": 1, "created_at": stamp,
                         "started_at": stamp, "health": "at_risk", "last_update_at": "2026-12-04T10:00:00.000Z"]],
        "initiative_projects": [["id": "ip1", "initiative_id": "n1", "project_id": "p1", "sort_order": 1, "created_at": stamp]],
        "initiative_updates": [["id": "nu1", "initiative_id": "n1", "user_id": "u2", "health": "at_risk", "body": "Sync slipped a week.",
                                "created_at": "2026-12-04T10:00:00.000Z"]],
        "issues": issues,
        "comments": [
            ["id": "k1", "issue_id": "i1", "user_id": "u2", "body": "Which build?", "created_at": "2026-12-02T10:00:00.000Z"],
            ["id": "k2", "issue_id": "i1", "user_id": "u1", "parent_id": "k1", "body": "Nightly 412", "created_at": "2026-12-02T11:00:00.000Z"],
            ["id": "k3", "issue_id": "i1", "user_id": "u1", "body": "Only here?", "anchor_quote": "2. save", "anchor_offset": 16,
             "created_at": "2026-12-02T12:00:00.000Z"],
            ["id": "dc1", "document_id": "d1", "user_id": "u2", "body": "Is this final?", "created_at": "2026-12-03T08:00:00.000Z"],
            ["id": "dc2", "document_id": "d1", "user_id": "u1", "parent_id": "dc1", "body": "Yes", "created_at": "2026-12-03T09:00:00.000Z"],
        ],
        "documents": [["id": "d1", "title": "Release plan", "body": "## Goals\n- Offline first", "revision": 1, "creator_id": "u1",
                       "location": "workspace", "created_at": stamp, "updated_at": stamp]],
    ], seq: 1)
    return ws
}

private let now = Dates.parse("2026-12-03T06:00:00.000Z")!

@MainActor
struct ExportTests {
    @Test func csvCellsQuoteDefuseAndEndInCRLF() {
        #expect(CSV.cell("plain") == "plain")
        #expect(CSV.cell("a,b") == "\"a,b\"")
        #expect(CSV.cell("say \"hi\"") == "\"say \"\"hi\"\"\"")
        #expect(CSV.cell("two\nlines") == "\"two\nlines\"")
        #expect(CSV.cell("=1+1") == "'=1+1")
        #expect(CSV.cell("-5") == "'-5")
        #expect(CSV.cell("@x,y") == "\"'@x,y\"")
        #expect(CSV.line(["a", "b,c", ""]) == "a,\"b,c\",\r\n")
        #expect(CSV.timestamp(Dates.parse("2026-12-01T12:00:00.000Z")) == "2026-12-01T12:00:00.000Z")
        #expect(CSV.timestamp(nil) == "")
    }

    @Test func viewExportWritesTheWorkspaceColumnsInViewOrder() throws {
        let ws = try fixture()
        let sections = ws.sections(IssueFilter(teamId: "t1", scope: .all))
        let result = try ws.exportIssues(sections, title: "Tangent Core › All issues", role: .member, now: now).get()
        #expect(result.rows == 2 && result.total == 2 && !result.truncated)
        #expect(result.fileName == "tangent-core-all-issues-2026-12-03.csv")
        let lines = result.csv.components(separatedBy: "\r\n")
        #expect(lines[0] == Workspace.issueCSVHeader.joined(separator: ","))
        #expect(Workspace.issueCSVHeader.count == 29)
        let crash = try #require(lines.first { $0.hasPrefix("TNG-1,") })
        #expect(crash == "TNG-1,Tangent Core,\"Crash on \"\"save\"\", then quit\",\"Steps:\n1. open\n2. save\",In Progress,3,High,p1,Offline mode,Jonas Weber,Maya Chen,\"Area: sync, bug\",4,Polish,2026-11-30T00:00:00.000Z,2026-12-14T00:00:00.000Z,2026-12-01T12:00:00.000Z,2026-12-02T09:30:00.000Z,2026-12-02T09:30:00.000Z,,,,,2026-12-20,,Ship 2.0,m1,Beta,High risk")
        let child = try #require(lines.first { $0.hasPrefix("TNG-2,") })
        #expect(child.contains(",'=SUM(A1),"), "formulas are defused: \(child)")
        #expect(child.contains(",TNG-1,"), "the parent's identifier: \(child)")
    }

    @Test func rowCapsFollowTheRoleAndGuestsCannotExport() throws {
        let ws = try fixture(issueCount: 2100)
        let all = ws.sections(IssueFilter(teamId: "t1", scope: .all))
        #expect(ws.exportIssues(all, title: "x", role: .guest) == .failure(.guestsCannotExport))
        let member = try ws.exportIssues(all, title: "x", role: .member).get()
        #expect(member.rows == 250 && member.total == 2102 && member.truncated)
        #expect(member.csv.components(separatedBy: "\r\n").filter { !$0.isEmpty }.count >= 251)
        #expect(member.summary == "Exported 250 of 2,102 issues: the first 250 in this view.")
        let owner = try ws.exportIssues(all, title: "x", role: .owner).get()
        #expect(owner.rows == 2000 && owner.truncated)
        #expect(ExportRole(ws.users["u3"]) == .guest && ExportRole(ws.users["u1"]) == .member && ExportRole(ws.users["u2"]) == .admin)
        #expect(ExportKind.projects.cap(.member) == 200 && ExportKind.projects.cap(.admin) == nil)
        #expect(ws.exportIssues([TangentKit.Issue](), title: "x", role: .admin) == .failure(.nothingToExport))
    }

    @Test func exportsRespectVisibleOrderAndIgnoreHiddenSelections() throws {
        let ws = try fixture()
        let first = try #require(ws.projects["p1"])
        let second = try #require(ws.projects["p2"])
        let grouped = [second, first, second]
        #expect(CSV.visibleRows(grouped, selection: []).map(\.id) == ["p2", "p1"])
        #expect(CSV.visibleRows(grouped, selection: ["p1", "p2"]).map(\.id) == ["p2", "p1"])
        #expect(CSV.visibleRows([first], selection: ["p2"]).isEmpty)
        #expect(ws.initiativesToExport(section: .active, arranged: [], selection: Set(ws.initiatives.keys)).isEmpty)
    }

    @Test func projectAndInitiativeListsExportAsRows() throws {
        let ws = try fixture()
        let projects = try ws.exportProjects(ws.sortedProjects, role: .member, now: now).get()
        let p = projects.csv.components(separatedBy: "\r\n")
        #expect(p[0] == "Name,Summary,Status,Milestones,Creator,Lead,Members,Created At,Started At,Target Date,Completed At,Canceled At,Teams,Initiatives")
        #expect(p.contains("Offline mode,Work without a network,In Progress,Beta,Maya Chen,Jonas Weber,\"Maya Chen, Jonas Weber\",2026-12-01T12:00:00.000Z,2026-11-01,2027-01-31,,,Tangent Core,Ship 2.0"))
        #expect(p.contains("\"Billing, v2\",,Completed,,,,,2026-12-01T12:00:00.000Z,,,2026-12-05T00:00:00.000Z,,Tangent Core,"))
        #expect(projects.fileName == "projects-2026-12-03.csv")
        // One selected project.
        let one = try ws.exportProjects([ws.projects["p2"]!], role: .member).get()
        #expect(one.rows == 1 && one.summary == "Exported 1 project.")
        #expect(ws.exportProjects(ws.sortedProjects, role: .guest) == .failure(.guestsCannotExport))

        let inits = try ws.exportInitiatives(Array(ws.initiatives.values), role: .admin, now: now).get()
        let i = inits.csv.components(separatedBy: "\r\n")
        #expect(i[0] == "Name,Description,Details,Status,Creator,Owner,Target Date,Created At,Started At,Completed At,Projects,Teams,Health,Latest Update,Latest Update Date")
        #expect(i[1] == "Ship 2.0,The big release,,Active,Maya Chen,Jonas Weber,2027-03-31,2026-12-01T12:00:00.000Z,2026-12-01T12:00:00.000Z,,Offline mode,Tangent Core,At risk,Sync slipped a week.,2026-12-04T10:00:00.000Z")
    }

    @Test func issuesCopyAsMarkdownWithTheirComments() throws {
        let ws = try fixture()
        let md = try #require(ws.issueMarkdown("i1"))
        #expect(md.hasPrefix("# TNG-1: Crash on \"save\", then quit\n\n- **Status:** In Progress\n- **Priority:** High\n- **Team:** Tangent Core\n- **Assignee:** Maya Chen\n- **Labels:** Area: sync, bug\n- **Project:** Offline mode\n- **Cycle:** 4 (Polish)\n- **Estimate:** 3\n- **Due date:** 2026-12-20\n- **Created by:** Jonas Weber\n- **Created:** 2026-12-01 12:00 UTC\n"))
        #expect(md.contains("\n## Description\n\nSteps:\n1. open\n2. save\n"))
        #expect(md.contains("\n## Comments\n\n### Jonas Weber, 2026-12-02 10:00 UTC\n\nWhich build?\n\n**Reply from Maya Chen, 2026-12-02 11:00 UTC:**\n\nNightly 412\n"))
        #expect(md.contains("### Maya Chen, 2026-12-02 12:00 UTC\n\n> 2. save\n\nOnly here?\n"), "an inline comment quotes its text")
        let two = try #require(ws.issuesMarkdown(["i1", "i2"]))
        #expect(two.components(separatedBy: "\n---\n\n").count == 2)
        #expect(two.contains("# TNG-2: =SUM(A1)") && two.contains("- **Parent:** TNG-1 Crash on"))
        #expect(two.contains("_No description._"))
        #expect(ws.issuesMarkdown(["nope"]) == nil)
    }

    @Test func aPageCopiesAsMarkdownWithItsComments() throws {
        let ws = try fixture()
        let md = try #require(ws.documentMarkdown("d1"))
        #expect(md == "# Release plan\n\n## Goals\n- Offline first\n\n## Comments\n\n### Jonas Weber, 2026-12-03 08:00 UTC\n\nIs this final?\n\n**Reply from Maya Chen, 2026-12-03 09:00 UTC:**\n\nYes\n")
    }

    @Test func aPrintedIssueShowsAbsoluteActivityTimes() throws {
        let ws = try fixture()
        let history = [HistoryEntry(kind: "changed", at: "2026-12-02T09:30:00.000Z", actorId: "u1", field: "state_id", from: .string("s1"), to: .string("s2"))]
        let utc = TimeZone(identifier: "UTC")!
        let p = try #require(ws.printable(issue: "i1", history: history, timeZone: utc))
        #expect(p.title == "TNG-1 Crash on \"save\", then quit")
        #expect(p.byline == "In Progress · High · Maya Chen · Area: sync, bug · Offline mode · Due 2026-12-20")
        let text = p.blocks.map { b -> String in
            switch b {
            case .heading(_, let t), .paragraph(let t), .quote(let t), .code(let t), .bullet(let t, _): t
            default: ""
            }
        }
        let activity = Array(text.drop { $0 != "Activity" })
        #expect(activity == [
            "Activity",
            "**Jonas Weber** created the issue · Dec 1, 2026 at 12:00 PM GMT",
            "**Maya Chen** changed status from Todo to In Progress · Dec 2, 2026 at 9:30 AM GMT",
            "**Jonas Weber** commented · Dec 2, 2026 at 10:00 AM GMT", "Which build?",
            "**Maya Chen** replied · Dec 2, 2026 at 11:00 AM GMT", "Nightly 412",
            "**Maya Chen** commented · Dec 2, 2026 at 12:00 PM GMT", "2. save", "Only here?",
        ])
        #expect(!text.joined().contains("ago"))
        #expect(Workspace.absoluteTime(Dates.parse("2026-12-01T12:00:00.000Z")!, timeZone: TimeZone(identifier: "Europe/Zurich")!) == "Dec 1, 2026 at 1:00 PM GMT+1")
    }
}

@Test func workspaceExportAnswersDecode() throws {
    let emailed = try JSONDecoder().decode(WorkspaceExportResult.self, from: Data(#"{"id":"e1","rows":12,"teams":2,"includePrivate":true,"emailedTo":"ada@example.com","expiresAt":"2026-12-02T00:00:00.000Z"}"#.utf8))
    #expect(emailed.summary == "Export of 12 issues from 2 teams is ready. A download link was emailed to ada@example.com; it works for 12 hours.")
    let linked = try JSONDecoder().decode(WorkspaceExportResult.self, from: Data(#"{"id":"e1","rows":1,"teams":1,"includePrivate":false,"emailedTo":null,"link":"https://t.example/exports/x","expiresAt":"2026-12-02T00:00:00.000Z"}"#.utf8))
    #expect(linked.link == "https://t.example/exports/x" && linked.summary.hasPrefix("Export of 1 issue from 1 team is ready. Email isn't set up"))
    #expect(AdminTable.teamMembers.fileName(now: Dates.parse("2026-12-03T06:00:00.000Z")!) == "tangent-team-members-2026-12-03.csv")
}
