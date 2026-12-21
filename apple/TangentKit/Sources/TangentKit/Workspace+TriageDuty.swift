import Foundation

/// Triage duty (`server/src/triage_duty.rs`): who in a team looks after its triage queue. An
/// unassigned issue that lands in triage is assigned to the first person on duty. An on-call
/// schedule (incident.io `schedule.shift_change_v1`, posted to the team's inbound address) can
/// set the duty as shifts change; it can also be set by hand here.
extension Workspace {
    /// People who can be on `teamId`'s triage duty: active people in the team.
    public func triageCandidates(_ teamId: String) -> [User] {
        members(of: teamId).filter { $0.active && !$0.isSystem }
    }

    /// Who is on duty now, in order (people who were suspended or left are skipped, as the
    /// server skips them when it assigns).
    public func triageOwners(_ teamId: String) -> [User] {
        let inTeam = Set(triageCandidates(teamId).map(\.id))
        return (teams[teamId]?.triageOwnerIds ?? []).filter(inTeam.contains).compactMap { users[$0] }
    }

    /// Add or remove one person from the duty (the first one added is assigned first).
    public func toggleTriageOwner(team teamId: String, _ userId: String) {
        guard var ids = teams[teamId]?.triageOwnerIds else { return }
        if let i = ids.firstIndex(of: userId) { ids.remove(at: i) } else { ids.append(userId) }
        setTriageOwners(team: teamId, ids)
    }

    public func setTriageOwners(team teamId: String, _ ids: [String]) {
        var seen = Set<String>()
        let ids = ids.filter { seen.insert($0).inserted }
        updateTeam(teamId, ["triage_owner_ids": .array(ids.map(JSON.string))])
    }

    /// The on-call schedule (its name or id in incident.io) whose shifts set the duty. Empty
    /// clears it.
    public func setTriageSchedule(team teamId: String, _ schedule: String) {
        let s = schedule.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (teams[teamId]?.triageSchedule ?? "") != s else { return }
        updateTeam(teamId, ["triage_schedule": s.isEmpty ? .null : .string(String(s.prefix(200)))])
    }
}
