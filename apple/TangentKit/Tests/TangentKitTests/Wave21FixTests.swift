import Foundation
import Testing
@testable import TangentKit

// Wave 21 fixes on the Mac side.

/// An issue delegated to an agent with nobody assigned shows no assignee in the detail view (it
/// has a Delegate row for the agent). The composer, with no Delegate row, still
/// shows the agent picked there.
@Test func delegatedIssueWithoutAssigneeShowsNoAssignee() {
    #expect(AssigneeChip.content(assigneeId: nil, delegateId: "agent-1", delegateShownElsewhere: true) == .none)
    #expect(AssigneeChip.content(assigneeId: "u1", delegateId: "agent-1", delegateShownElsewhere: true) == .person("u1"))
    #expect(AssigneeChip.content(assigneeId: nil, pendingEmail: "new@example.com", delegateId: "agent-1", delegateShownElsewhere: true) == .invited("new@example.com"))
    #expect(AssigneeChip.content(assigneeId: nil, delegateId: "agent-1", delegateShownElsewhere: false) == .agent("agent-1"))
    #expect(AssigneeChip.content(assigneeId: nil, delegateId: nil, delegateShownElsewhere: false) == .none)
}
