import Foundation

// Release permissions and automations (RLS-04, RLS-05, RLS-10, RLS-15, RLS-16). The server
// (`server/src/releases.rs`, `server/src/release_ci.rs`) owns the rules; these mirror them so
// the apps show only the controls that will work.

/// RLS-10: a team's rule moving its issues to a status when a release completes, in any
/// pipeline (`pipelineIds` empty) or only the listed ones.
public struct ReleaseStatusRule: Record {
    public static let entity = "release_status_rules"
    public let id: String
    public var teamId: String
    public var stateId: String
    public var pipelineIds: [String]
    public var enabled: Bool
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let team = row["team_id"]?.string, let state = row["state_id"]?.string else { return nil }
        self.id = id
        teamId = team
        stateId = state
        pipelineIds = row["pipeline_ids"]?.array?.compactMap(\.string) ?? []
        enabled = row["enabled"]?.bool ?? true
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// RLS-15: a pipeline access key as listings show it (the secret is shown once, when made).
public struct PipelineKey: Codable, Identifiable, Equatable, Sendable {
    public var id: String
    public var pipelineId: String
    public var name: String
    public var prefix: String
    public var createdAt: String
    public var lastUsedAt: String?
    enum CodingKeys: String, CodingKey { case id, name, prefix, pipelineId = "pipeline_id", createdAt = "created_at", lastUsedAt = "last_used_at" }
}

public struct PipelineKeyList: Codable, Sendable { public var keys: [PipelineKey] }
public struct NewPipelineKey: Codable, Sendable {
    public var key: String
    public var row: PipelineKey
}

extension ReleasePipeline {
    /// The path filters as one line each, for the settings field.
    public var pathFilterText: String { pathFilters.joined(separator: ", ") }

    /// Patterns typed into the path filter field: split on commas and lines, trimmed, once each.
    public static func pathFilters(from text: String) -> [String] {
        var out: [String] = []
        for part in text.split(whereSeparator: { $0 == "," || $0.isNewline }) {
            let p = part.trimmingCharacters(in: .whitespaces)
            if !p.isEmpty, p != "!", !out.contains(p) { out.append(p) }
        }
        return out
    }

    /// Whether `path` matches glob `pattern` the way the server reads it (`release_ci.rs`):
    /// `*` within a segment, `**` across segments, `?` one character, a trailing `/` everything below.
    public static func matches(_ pattern: String, _ path: String) -> Bool {
        var p = pattern.trimmingCharacters(in: .whitespaces)
        if p.hasPrefix("./") { p.removeFirst(2) }
        while p.hasPrefix("/") { p.removeFirst() }
        if p.hasSuffix("/") { p += "**" }
        var s = path
        while s.hasPrefix("/") { s.removeFirst() }
        return glob(Array(p.utf8), 0, Array(s.utf8), 0)
    }

    /// Dynamic programming over (pattern, path) positions, like the server's matcher: time is
    /// `O(pattern × path)` for any pattern, with no backtracking. `ok[i][j]`: `p[i...]` matches `s[j...]`.
    private static func glob(_ p: [UInt8], _ i0: Int, _ s: [UInt8], _ j0: Int) -> Bool {
        let n = s.count, slash = UInt8(ascii: "/"), star = UInt8(ascii: "*"), q = UInt8(ascii: "?")
        var rows = Array(repeating: Array(repeating: false, count: n + 1), count: 4)  // ok[i], ok[i+1], ok[i+2], ok[i+3]
        rows[0][n] = true
        var i = p.count
        while i > i0 {
            i -= 1
            rows = [rows[3], rows[0], rows[1], rows[2]]
            let double = p[i] == star && i + 1 < p.count && p[i + 1] == star
            for j in stride(from: n, through: 0, by: -1) {
                if double {
                    rows[0][j] = rows[2][j] || (j < n && rows[0][j + 1]) || (i + 2 < p.count && p[i + 2] == slash && rows[3][j])
                } else if p[i] == star {
                    rows[0][j] = rows[1][j] || (j < n && s[j] != slash && rows[0][j + 1])
                } else if p[i] == q {
                    rows[0][j] = j < n && s[j] != slash && rows[1][j + 1]
                } else {
                    rows[0][j] = j < n && s[j] == p[i] && rows[1][j + 1]
                }
            }
        }
        return rows[0][j0]
    }
}

extension Workspace {
    // MARK: Who edits a pipeline (RLS-04)

    /// Workspace admins, and people who own every team linked to the pipeline; a pipeline with
    /// no teams follows the workspace permission `manage_release_pipelines` (admins by default).
    /// Guests never.
    public func canEditPipeline(_ id: String, permissions: MemberAdminAPI.Permissions?) -> Bool {
        guard let me, me.active, !me.isGuest, let p = releasePipelines[id] else { return false }
        if me.isAdmin { return true }
        if p.teamIds.isEmpty { return canManagePipelines(permissions) }
        return p.teamIds.allSatisfy { membership(team: $0, user: me.id)?.isOwner == true }
    }

    /// Whether I may make a pipeline (RLS-04): whoever manages pipelines (admins, or the workspace
    /// permission `manage_release_pipelines`), and team owners for the teams they own. Guests never.
    public func canCreatePipeline(permissions: MemberAdminAPI.Permissions?) -> Bool {
        guard let me, me.active, !me.isGuest else { return false }
        return canManagePipelines(permissions) || !ownedActiveTeams.isEmpty
    }

    /// Teams a new pipeline may be linked to: every active team for those who manage pipelines,
    /// else the teams I own (the server refuses a link to any other).
    public func pipelineCreationTeams(permissions: MemberAdminAPI.Permissions?) -> [Team] {
        guard let me, me.active, !me.isGuest else { return [] }
        let all = canManagePipelines(permissions) ? teams.values.filter(\.isActive) : ownedActiveTeams
        return all.sorted { ($0.name.lowercased(), $0.id) < ($1.name.lowercased(), $1.id) }
    }

    /// The teams the New pipeline sheet starts with: none for those who manage pipelines (a
    /// teamless pipeline), else every team I own, since an owner's pipeline needs linked teams.
    public func defaultPipelineTeams(permissions: MemberAdminAPI.Permissions?) -> [String] {
        canManagePipelines(permissions) ? [] : pipelineCreationTeams(permissions: permissions).map(\.id)
    }

    /// Whether a new pipeline linked to `teamIds` would be accepted for me.
    public func mayCreatePipeline(teamIds: [String], permissions: MemberAdminAPI.Permissions?) -> Bool {
        guard canCreatePipeline(permissions: permissions) else { return false }
        if teamIds.isEmpty { return canManagePipelines(permissions) }
        if me?.isAdmin == true { return true }
        let owned = Set(ownedActiveTeams.map(\.id))
        return teamIds.allSatisfy { owned.contains($0) }
    }

    private var ownedActiveTeams: [Team] {
        guard let me else { return [] }
        return teams.values.filter { $0.isActive && membership(team: $0.id, user: me.id)?.isOwner == true }
    }

    /// The pipelines the issue's Release menu lists: those linked to the issue's team first, as
    /// suggestions, then the others (each group by name).
    public func pipelinesForAdding(issue id: String) -> (suggested: [ReleasePipeline], others: [ReleasePipeline]) {
        let team = issues[id]?.teamId
        let all = activePipelines
        guard let team else { return ([], all) }
        return (all.filter { $0.teamIds.contains(team) }, all.filter { !$0.teamIds.contains(team) })
    }

    /// Teams the pipeline's team picker offers: every team for admins; for a team owner, the
    /// teams they own (linking any other would lock them out) plus those already linked.
    public func linkableTeams(for pipeline: String) -> [Team] {
        guard let me else { return [] }
        let linked = Set(releasePipelines[pipeline]?.teamIds ?? [])
        return teams.values
            .filter { me.isAdmin || linked.contains($0.id) || membership(team: $0.id, user: me.id)?.isOwner == true }
            .sorted { ($0.name.lowercased(), $0.id) < ($1.name.lowercased(), $1.id) }
    }

    /// Links the pipeline to `teamIds` (sends nothing when unchanged).
    public func setPipelineTeams(_ id: String, _ teamIds: [String]) {
        guard let p = releasePipelines[id] else { return }
        var seen: [String] = []
        for t in teamIds where !seen.contains(t) && teams[t] != nil { seen.append(t) }
        guard Set(seen) != Set(p.teamIds) else { return }
        updatePipeline(id, ["team_ids": .array(seen.map(JSON.string))])
    }

    /// The pipeline's linked teams' names, for its row.
    public func pipelineTeamNames(_ id: String) -> String {
        let names = (releasePipelines[id]?.teamIds ?? []).compactMap { teams[$0]?.name }
        return names.isEmpty ? "No teams" : names.joined(separator: ", ")
    }

    // MARK: Carry open issues forward (RLS-05)

    public func setCarryOver(_ id: String, _ on: Bool) {
        guard let p = releasePipelines[id], p.type == .scheduled, p.carryOver != on else { return }
        updatePipeline(id, ["carry_over": .bool(on)])
    }

    // MARK: Path filters (RLS-16)

    public func setPathFilters(_ id: String, _ text: String) {
        guard let p = releasePipelines[id] else { return }
        let list = ReleasePipeline.pathFilters(from: text)
        guard list != p.pathFilters else { return }
        updatePipeline(id, ["path_filters": .array(list.map(JSON.string))])
    }

    // MARK: Release status automations (RLS-10)

    public var releaseStatusRulesById: [String: ReleaseStatusRule] {
        indexed("releaseStatusRules", on: [ReleaseStatusRule.entity]) { rawRows(ReleaseStatusRule.entity).compactMapValues(ReleaseStatusRule.init(row:)) }
    }

    /// A team's release automations, oldest first.
    public func releaseStatusRules(team: String) -> [ReleaseStatusRule] {
        releaseStatusRulesById.values.filter { $0.teamId == team }.sorted { ($0.createdAt, $0.id) < ($1.createdAt, $1.id) }
    }

    /// Team configuration, like the team's other settings (MEM-11, `TeamRules.mayConfigure`):
    /// anyone but guests who can see the team, or only its owners and admins when the team keeps
    /// its settings with owners; nobody while the team is retired or deleted. The server checks
    /// the same (`releases.rs` `check_status_rule`, `teams.rs` `TEAM_WORK`).
    public func mayEditReleaseRules(team: String) -> Bool {
        guard let me, me.active, !me.isGuest, let t = teams[team] else { return false }
        return TeamRules.mayConfigure(self, team: t)
    }

    /// "When a release in iOS completes, move to Done".
    public func releaseRuleSummary(_ r: ReleaseStatusRule) -> String {
        let pipes = r.pipelineIds.compactMap { releasePipelines[$0]?.name }
        let where_ = pipes.isEmpty ? "any pipeline" : pipes.joined(separator: " or ")
        return "When a release in \(where_) completes, move to \(states[r.stateId]?.name ?? "a removed status")"
    }

    @discardableResult
    public func createReleaseRule(team: String, stateId: String, pipelineIds: [String]) -> String? {
        guard states[stateId]?.teamId == team, mayEditReleaseRules(team: team) else { return nil }
        let id = UUID().uuidString.lowercased()
        submit([Mutation(entity: ReleaseStatusRule.entity, id: id, kind: "create",
                         data: ["team_id": .string(team), "state_id": .string(stateId), "pipeline_ids": .array(pipelineIds.map(JSON.string))])])
        patchLocal(entity: ReleaseStatusRule.entity, id: id, ["created_at": .string(Dates.now()), "enabled": .bool(true)])
        return id
    }

    public func updateReleaseRule(_ id: String, stateId: String? = nil, pipelineIds: [String]? = nil, enabled: Bool? = nil) {
        guard let r = releaseStatusRulesById[id] else { return }
        var data: Row = [:]
        if let stateId, stateId != r.stateId, states[stateId]?.teamId == r.teamId { data["state_id"] = .string(stateId) }
        if let pipelineIds, pipelineIds != r.pipelineIds { data["pipeline_ids"] = .array(pipelineIds.map(JSON.string)) }
        if let enabled, enabled != r.enabled { data["enabled"] = .bool(enabled) }
        guard !data.isEmpty else { return }
        submit([Mutation(entity: ReleaseStatusRule.entity, id: id, kind: "update", data: data)])
    }

    public func deleteReleaseRule(_ id: String) {
        guard releaseStatusRulesById[id] != nil else { return }
        submit([Mutation(entity: ReleaseStatusRule.entity, id: id, kind: "delete")])
    }
}

// MARK: Access keys (RLS-15)

extension SyncEngine {
    public func pipelineKeys(_ pipeline: String) async throws -> [PipelineKey] {
        guard let req = request("/api/releases/pipelines/\(pipeline)/keys") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(PipelineKeyList.self, from: try await send(req)).keys
    }

    /// Generates a key; the answer's `key` is shown once and never again.
    public func createPipelineKey(_ pipeline: String, name: String) async throws -> NewPipelineKey {
        let body = try JSONSerialization.data(withJSONObject: ["name": name])
        guard let req = request("/api/releases/pipelines/\(pipeline)/keys", method: "POST", body: body) else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(NewPipelineKey.self, from: try await send(req))
    }

    public func revokePipelineKey(_ pipeline: String, key: String) async throws {
        guard let req = request("/api/releases/pipelines/\(pipeline)/keys/\(key)", method: "DELETE") else { throw SyncError.badResponse(0) }
        _ = try await send(req)
    }
}
