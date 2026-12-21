import Foundation

/// Invite and assign (MEM-21, `server/src/invite_assign.rs`): an issue's assignee or a project's
/// lead can be someone invited who has not joined yet. The pickers invite them (with the teams
/// that let them see the work) and then name them; the server hands the work over when they
/// accept the invite and clears it when the invite lapses.
@MainActor public enum InviteAssign {
    /// A typed address, trimmed and lowercased, or nil when it is not an email address.
    public static func address(_ text: String) -> String? {
        let e = text.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let parts = e.split(separator: "@", omittingEmptySubsequences: false)
        guard parts.count == 2, !parts[0].isEmpty, parts[1].contains("."), !parts[1].hasPrefix("."), !parts[1].hasSuffix("."),
              !e.contains(where: \.isWhitespace) else { return nil }
        return e
    }

    /// The teams an invite needs so its person sees these issues.
    public static func teams(forIssues ids: [String], in ws: Workspace) -> [String] {
        Array(Set(ids.compactMap { ws.issues[$0]?.teamId })).sorted()
    }

    /// The teams an invite needs so its person sees this project: those of its teams I see.
    public static func teams(forProject id: String, in ws: Workspace) -> [String] {
        (ws.projects[id]?.teamIds ?? []).filter { ws.teams[$0] != nil }.sorted()
    }

    /// What an assignee chip shows: a person, someone invited, or nothing.
    public static func assigneeTitle(_ issue: Issue, in ws: Workspace) -> String? {
        if let id = issue.assigneeId, let u = ws.users[id] { return u.name }
        return issue.pendingAssigneeEmail.map { "\($0) (invited)" }
    }
}

extension Workspace {
    /// Assign issues to someone invited (the server checks the invite and clears the real
    /// assignee).
    public func assignPending(_ ids: [String], email: String) {
        updateIssues(ids, ["pending_assignee_email": .string(email), "assignee_id": .null])
    }

    /// Make someone invited the project's lead.
    public func leadPending(_ projectId: String, email: String) {
        updateProject(projectId, ["pending_lead_email": .string(email), "lead_id": .null])
    }
}
