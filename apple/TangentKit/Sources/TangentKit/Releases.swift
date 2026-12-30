import Foundation

// Releases (RLS-01..RLS-03, RLS-06..RLS-09, RLS-12, RLS-14). The server (`server/src/releases.rs`)
// owns the rules; the replica keeps its rows as raw records and reads them here. A pipeline is
// continuous or scheduled, has stages (only started ones are added, edited or frozen), and
// holds releases; issues join releases through `issue_releases`; release notes make up each
// pipeline's changelog.

public enum ReleasePipelineType: String, CaseIterable, Sendable {
    case continuous, scheduled
    public var title: String { self == .continuous ? "Continuous" : "Scheduled" }
    public var blurb: String {
        switch self {
        case .continuous: "Every deploy becomes a release, already shipped."
        case .scheduled: "Planned releases with dates that collect issues until you ship them."
        }
    }
}

public enum ReleaseStageType: String, CaseIterable, Sendable {
    case planned, started, completed, canceled
    public var title: String {
        switch self {
        case .planned: "Planned"
        case .started: "In progress"
        case .completed: "Released"
        case .canceled: "Canceled"
        }
    }
    var rank: Int { Self.allCases.firstIndex(of: self) ?? 0 }
    public var isOpen: Bool { self == .planned || self == .started }
}

/// Why a pipeline's Branch or Repository wasn't saved.
public enum PipelineSourceError: Error, Equatable, Sendable {
    case branch, repository

    public var message: String {
        switch self {
        case .branch: "A branch name has no spaces, such as main or release/1.4."
        case .repository: "Repository is owner/name, such as tangent-dev/tangent."
        }
    }
}

public struct ReleasePipeline: Record {
    public static let entity = "release_pipelines"
    public let id: String
    public var name: String
    public var type: ReleasePipelineType
    public var isProduction: Bool
    public var autoChangelog: Bool
    public var teamIds: [String]
    public var deletedAt: Date?
    public var slugId: String
    public var createdAt: Date
    /// The code-host branch the pipeline follows (pushes and deployments of it), and the
    /// repository (`owner/name`) when only one repository's branch counts.
    public var branch: String?
    public var repository: String?
    /// RLS-05: a scheduled pipeline moves a shipped release's open issues to the next release.
    public var carryOver: Bool
    /// RLS-16: glob patterns; only commits touching matching files count (empty: every commit).
    public var pathFilters: [String]
    /// RLS-13: the template AI-written notes follow (nil: the default), and whether a release
    /// that completes gets one (AIWriting.swift).
    public var notesTemplate: String?
    public var aiNotes: Bool

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        type = row["type"]?.string.flatMap(ReleasePipelineType.init(rawValue:)) ?? .continuous
        isProduction = row["is_production"]?.bool ?? true
        autoChangelog = row["auto_changelog"]?.bool ?? false
        teamIds = row["team_ids"]?.array?.compactMap(\.string) ?? []
        deletedAt = Dates.parse(row["deleted_at"]?.string)
        slugId = row["slug_id"]?.string ?? ""
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        branch = row["branch"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        repository = row["repository"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        carryOver = type == .scheduled && (row["carry_over"]?.bool ?? false)
        pathFilters = row["path_filters"]?.array?.compactMap(\.string) ?? []
        notesTemplate = row["notes_template"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        aiNotes = row["ai_notes"]?.bool ?? false
    }

    /// When a deleted pipeline goes for good (30 days after it was deleted).
    public var purgesAt: Date? { deletedAt.map { $0.addingTimeInterval(30 * 86_400) } }
}

public struct ReleaseStage: Record {
    public static let entity = "release_stages"
    public let id: String
    public var pipelineId: String
    public var name: String
    public var type: ReleaseStageType
    public var color: String
    public var position: Double
    public var frozen: Bool

    public init?(row: Row) {
        guard let id = row["id"]?.string, let p = row["pipeline_id"]?.string, let name = row["name"]?.string,
              let type = row["type"]?.string.flatMap(ReleaseStageType.init(rawValue:)) else { return nil }
        self.id = id
        pipelineId = p
        self.name = name
        self.type = type
        color = row["color"]?.string ?? "#8A8F98"
        position = row["position"]?.double ?? 0
        frozen = row["frozen"]?.bool ?? false
    }
}

public struct Release: Record {
    public static let entity = "releases"
    public let id: String
    public var pipelineId: String
    public var name: String
    public var version: String?
    public var commitSha: String?
    public var description: String
    public var stageId: String?
    public var startDate: String?
    public var targetDate: String?
    public var status: ReleaseStageType?
    public var startedAt: Date?
    public var completedAt: Date?
    public var canceledAt: Date?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let p = row["pipeline_id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        pipelineId = p
        self.name = name
        version = row["version"]?.string
        commitSha = row["commit_sha"]?.string
        description = row["description"]?.string ?? ""
        stageId = row["stage_id"]?.string
        startDate = row["start_date"]?.string
        targetDate = row["target_date"]?.string
        status = row["status"]?.string.flatMap(ReleaseStageType.init(rawValue:))
        startedAt = Dates.parse(row["started_at"]?.string)
        completedAt = Dates.parse(row["completed_at"]?.string)
        canceledAt = Dates.parse(row["canceled_at"]?.string)
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }

    /// The moment the release counts from in date order: shipped, else made.
    public var date: Date { completedAt ?? createdAt }
}

public struct IssueRelease: Record {
    public static let entity = "issue_releases"
    public let id: String
    public var issueId: String
    public var releaseId: String
    public var source: String
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let i = row["issue_id"]?.string, let r = row["release_id"]?.string else { return nil }
        self.id = id
        issueId = i
        releaseId = r
        source = row["source"]?.string ?? "manual"
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

public struct ReleaseNote: Record {
    public static let entity = "release_notes"
    public let id: String
    public var pipelineId: String
    public var title: String?
    public var content: String
    public var releaseIds: [String]
    /// The issues a generated note lists, as the server sent them to me: only issues in teams I see.
    public var issueIds: [String]
    public var generated: Bool
    public var createdAt: Date
    /// RLS-13: the agent wrote it, and no person has edited it since.
    public var ai: ReleaseNoteAI?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let p = row["pipeline_id"]?.string else { return nil }
        ai = ReleaseNoteAI(row["ai"])
        self.id = id
        pipelineId = p
        title = row["title"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        content = row["content"]?.string ?? ""
        releaseIds = row["release_ids"]?.array?.compactMap(\.string) ?? []
        issueIds = row["issues"]?.array?.compactMap { $0.object?["id"]?.string } ?? []
        generated = row["generated"]?.bool ?? false
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

extension Workspace {
    // MARK: Reading

    public var releasePipelines: [String: ReleasePipeline] { indexed("releasePipelines", on: [ReleasePipeline.entity]) { rawRows(ReleasePipeline.entity).compactMapValues(ReleasePipeline.init(row:)) } }
    public var releaseStages: [String: ReleaseStage] { indexed("releaseStages", on: [ReleaseStage.entity]) { rawRows(ReleaseStage.entity).compactMapValues(ReleaseStage.init(row:)) } }
    public var releases: [String: Release] { indexed("releases", on: [Release.entity]) { rawRows(Release.entity).compactMapValues(Release.init(row:)) } }
    public var issueReleases: [String: IssueRelease] { indexed("issueReleases", on: [IssueRelease.entity]) { rawRows(IssueRelease.entity).compactMapValues(IssueRelease.init(row:)) } }
    public var releaseNotes: [String: ReleaseNote] { indexed("releaseNotes", on: [ReleaseNote.entity]) { rawRows(ReleaseNote.entity).compactMapValues(ReleaseNote.init(row:)) } }

    /// Pipelines in use, by name: the sidebar's Releases list and every picker.
    public var activePipelines: [ReleasePipeline] {
        releasePipelines.values.filter { $0.deletedAt == nil }.sorted { ($0.name.lowercased(), $0.id) < ($1.name.lowercased(), $1.id) }
    }
    /// Recently deleted pipelines, newest first (restorable for 30 days).
    public var deletedPipelines: [ReleasePipeline] {
        releasePipelines.values.filter { $0.deletedAt != nil }.sorted { ($0.deletedAt ?? .distantPast) > ($1.deletedAt ?? .distantPast) }
    }

    public func stages(of pipeline: String) -> [ReleaseStage] {
        releaseStages.values.filter { $0.pipelineId == pipeline }.sorted { ($0.position, $0.name) < ($1.position, $1.name) }
    }

    /// The type a release is at: its stage's, else what the server last said.
    public func releaseStatus(_ r: Release) -> ReleaseStageType {
        r.stageId.flatMap { releaseStages[$0]?.type } ?? r.status ?? .planned
    }

    /// A pipeline's releases: open ones first (soonest target first, undated last), then shipped
    /// and canceled ones, newest first.
    public func releases(in pipeline: String) -> [Release] {
        let all = releases.values.filter { $0.pipelineId == pipeline }
        let open = all.filter { releaseStatus($0).isOpen }.sorted { ($0.targetDate ?? "9999", $0.createdAt) < ($1.targetDate ?? "9999", $1.createdAt) }
        let done = all.filter { !releaseStatus($0).isOpen }.sorted { $0.date > $1.date }
        return open + done
    }

    /// issue id → its releases, newest first. Releases of a pipeline in Recently deleted are not
    /// shown on issues (nothing in a deleted pipeline is live until it is restored).
    private var releasesByIssue: [String: [Release]] {
        indexed("releasesByIssue") {
            let live = releases.filter { releasePipelines[$0.value.pipelineId].map { $0.deletedAt == nil } ?? false }
            var out: [String: [Release]] = [:]
            for l in issueReleases.values { if let r = live[l.releaseId] { out[l.issueId, default: []].append(r) } }
            return out.mapValues { $0.sorted { ($0.date, $0.id) > ($1.date, $1.id) } }
        }
    }

    public func releases(ofIssue id: String) -> [Release] { releasesByIssue[id] ?? [] }

    /// The latest release an issue is in, for its chip and the release column.
    public func releaseChip(_ issueId: String) -> String? { releases(ofIssue: issueId).first?.name }

    public func issues(inRelease id: String) -> [Issue] {
        let ids = Set(issueReleases.values.filter { $0.releaseId == id }.map(\.issueId))
        return issues.values.filter { ids.contains($0.id) }.sorted { (teams[$0.teamId]?.key ?? "", $0.number ?? 0) < (teams[$1.teamId]?.key ?? "", $1.number ?? 0) }
    }

    /// (release, pipeline, stage) for each release of each issue: what the release filters read.
    var releaseFacts: [String: [(release: String, pipeline: String, stage: String?)]] {
        indexed("releaseFacts") {
            let rel = releases
            var out: [String: [(release: String, pipeline: String, stage: String?)]] = [:]
            for l in issueReleases.values { if let r = rel[l.releaseId] { out[l.issueId, default: []].append((r.id, r.pipelineId, r.stageId)) } }
            return out
        }
    }

    // MARK: Changelog (RLS-14)

    /// A note's date: its newest covered release, else when it was written.
    public func noteDate(_ n: ReleaseNote) -> Date { n.releaseIds.compactMap { releases[$0]?.date }.max() ?? n.createdAt }

    /// A pipeline's release notes, newest first.
    public func changelog(of pipeline: String) -> [ReleaseNote] {
        releaseNotes.values.filter { $0.pipelineId == pipeline }.sorted { (noteDate($0), $0.id) > (noteDate($1), $1.id) }
    }

    /// The note's own title, else its releases' names.
    public func noteTitle(_ n: ReleaseNote) -> String {
        if let t = n.title { return t }
        let names = n.releaseIds.compactMap { releases[$0] }.sorted { $0.date < $1.date }.map(\.name)
        return names.isEmpty ? "Release notes" : names.joined(separator: ", ")
    }

    public func notes(ofRelease id: String) -> [ReleaseNote] {
        releaseNotes.values.filter { $0.releaseIds.contains(id) }.sorted { $0.createdAt > $1.createdAt }
    }

    // MARK: Stage rules (the server enforces the same)

    public func canAddStage(to pipeline: String) -> Bool {
        releasePipelines[pipeline].map { $0.type == .scheduled && $0.deletedAt == nil } ?? false
    }

    /// Only started stages freeze, and one started stage stays unfrozen.
    public func canFreeze(_ stageId: String) -> Bool {
        guard let s = releaseStages[stageId], s.type == .started, !s.frozen else { return false }
        return stages(of: s.pipelineId).contains { $0.id != s.id && $0.type == .started && !$0.frozen }
    }

    public func canUnfreeze(_ stageId: String) -> Bool { releaseStages[stageId]?.frozen == true }

    public func canRemoveStage(_ stageId: String) -> Bool {
        guard let s = releaseStages[stageId], s.type == .started else { return false }
        if releases.values.contains(where: { $0.stageId == s.id }) { return false }
        return stages(of: s.pipelineId).contains { $0.id != s.id && $0.type == .started && !$0.frozen }
    }

    // MARK: Writing

    @discardableResult
    public func createPipeline(name: String, type: ReleasePipelineType, isProduction: Bool = true, teamIds: [String] = []) -> String {
        let id = UUID().uuidString.lowercased()
        var data: Row = ["name": .string(name), "type": .string(type.rawValue), "is_production": .bool(isProduction)]
        if !teamIds.isEmpty { data["team_ids"] = .array(teamIds.map(JSON.string)) }
        submit([Mutation(entity: ReleasePipeline.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: ReleasePipeline.entity, id: id, ["created_at": .string(Dates.now()), "team_ids": .array(teamIds.map(JSON.string))])
        return id
    }

    public func updatePipeline(_ id: String, _ fields: Row) {
        guard releasePipelines[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: ReleasePipeline.entity, id: id, kind: "update", data: fields)])
    }

    /// The fields a change to a pipeline's Branch or Repository sends, or why it can't: text is
    /// trimmed, empty clears it (null), and a repository is `owner/name` (the server's rule).
    /// Nil fields are left as they are.
    public static func pipelineSourceFields(branch: String?, repository: String?) -> Result<Row, PipelineSourceError> {
        var out: Row = [:]
        if let b = branch {
            let t = b.trimmingCharacters(in: .whitespacesAndNewlines)
            if t.contains(where: \.isWhitespace) { return .failure(.branch) }
            out["branch"] = t.isEmpty ? .null : .string(t)
        }
        if let r = repository {
            let t = r.trimmingCharacters(in: .whitespacesAndNewlines)
            if !t.isEmpty {
                let parts = t.split(separator: "/", omittingEmptySubsequences: false)
                guard parts.count == 2, parts.allSatisfy({ !$0.isEmpty && !$0.contains(where: \.isWhitespace) }) else { return .failure(.repository) }
            }
            out["repository"] = t.isEmpty ? .null : .string(t)
        }
        return .success(out)
    }

    /// Sets the branch a pipeline follows and, optionally, its repository (admins: the same
    /// `manage_release_pipelines` permission as other pipeline settings; the server checks).
    /// Returns the problem when the input is refused; sends nothing when nothing changes.
    @discardableResult
    public func setPipelineSource(_ id: String, branch: String? = nil, repository: String? = nil) -> PipelineSourceError? {
        guard let p = releasePipelines[id] else { return nil }
        switch Self.pipelineSourceFields(branch: branch, repository: repository) {
        case .failure(let e): return e
        case .success(var fields):
            if fields["branch"] == JSON.from(p.branch) { fields["branch"] = nil }
            if fields["repository"] == JSON.from(p.repository) { fields["repository"] = nil }
            updatePipeline(id, fields)
            return nil
        }
    }

    /// Moves a pipeline to Recently deleted (the server stamps the time).
    public func deletePipeline(_ id: String) { updatePipeline(id, ["deleted_at": .string(Dates.now())]) }

    /// What the confirmation asks before a pipeline goes to Recently deleted (nil: nothing to
    /// delete). Every delete control shows it first.
    public func pipelineDeletePrompt(_ id: String) -> (title: String, message: String, confirm: String)? {
        guard let p = releasePipelines[id], p.deletedAt == nil else { return nil }
        let n = releases.values.filter { $0.pipelineId == id }.count
        let what = n == 0 ? "It has no releases." : "Its \(n) release\(n == 1 ? "" : "s") and \(n == 1 ? "its" : "their") notes go with it."
        return ("Delete \(p.name)?", "\(what) It stays in Recently deleted for 30 days, where an admin can restore it.", "Delete pipeline")
    }

    /// Who may create, edit and delete pipelines and their stages (RLS-04): the workspace
    /// permission `manage_release_pipelines` (admins by default; an owner can let members, in
    /// Settings › Workspace permissions). The server's answer for me wins once loaded. Guests never.
    public func canManagePipelines(_ permissions: MemberAdminAPI.Permissions?) -> Bool {
        MemberRules.may("manage_release_pipelines", me: me, permissions: permissions)
    }
    public func restorePipeline(_ id: String) { updatePipeline(id, ["deleted_at": .null]) }
    /// Removes a deleted pipeline for good, with its releases.
    public func purgePipeline(_ id: String) {
        guard releasePipelines[id]?.deletedAt != nil else { return }
        submit([Mutation(entity: ReleasePipeline.entity, id: id, kind: "delete")])
    }

    @discardableResult
    public func createStage(pipeline: String, name: String, color: String = "#E8B33A", frozen: Bool = false) -> String? {
        guard canAddStage(to: pipeline) else { return nil }
        let id = UUID().uuidString.lowercased()
        var data: Row = ["pipeline_id": .string(pipeline), "name": .string(name), "type": .string("started"), "color": .string(color)]
        if frozen { data["frozen"] = .bool(true) }
        submit([Mutation(entity: ReleaseStage.entity, id: id, kind: "create", data: data)])
        return id
    }

    public func updateStage(_ id: String, _ fields: Row) {
        guard releaseStages[id]?.type == .started, !fields.isEmpty else { return }
        submit([Mutation(entity: ReleaseStage.entity, id: id, kind: "update", data: fields)])
    }

    public func setFrozen(_ id: String, _ on: Bool) {
        guard on ? canFreeze(id) : canUnfreeze(id) else { return }
        updateStage(id, ["frozen": .bool(on)])
    }

    public func removeStage(_ id: String) {
        guard canRemoveStage(id) else { return }
        submit([Mutation(entity: ReleaseStage.entity, id: id, kind: "delete")])
    }

    @discardableResult
    public func createRelease(pipeline: String, name: String, version: String? = nil, commitSha: String? = nil, stageId: String? = nil,
                              startDate: String? = nil, targetDate: String? = nil, description: String? = nil) -> String {
        let id = UUID().uuidString.lowercased()
        var data: Row = ["pipeline_id": .string(pipeline), "name": .string(name)]
        if let version, !version.isEmpty { data["version"] = .string(version) }
        if let commitSha, !commitSha.isEmpty { data["commit_sha"] = .string(commitSha) }
        if let stageId { data["stage_id"] = .string(stageId) }
        if let startDate { data["start_date"] = .string(startDate) }
        if let targetDate { data["target_date"] = .string(targetDate) }
        if let description, !description.isEmpty { data["description"] = .string(description) }
        submit([Mutation(entity: Release.entity, id: id, kind: "create", data: data)])
        // Shown with the server's default stage until it answers.
        let kind = releasePipelines[pipeline]?.type == .continuous ? ReleaseStageType.completed : .started
        var local: Row = ["created_at": .string(Dates.now())]
        if stageId == nil, let s = stages(of: pipeline).first(where: { $0.type == kind }) { local["stage_id"] = .string(s.id); local["status"] = .string(kind.rawValue) }
        patchLocal(entity: Release.entity, id: id, local)
        return id
    }

    public func updateRelease(_ id: String, _ fields: Row) {
        guard releases[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Release.entity, id: id, kind: "update", data: fields)])
    }

    /// The release page's description field: sends the text when it changed (blank clears it).
    @discardableResult
    public func setReleaseDescription(_ id: String, _ text: String) -> Bool {
        guard let r = releases[id] else { return false }
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard t != r.description.trimmingCharacters(in: .whitespacesAndNewlines) else { return false }
        updateRelease(id, ["description": .string(t)])
        return true
    }

    public func setReleaseStage(_ id: String, _ stageId: String) {
        guard let s = releaseStages[stageId], releases[id]?.pipelineId == s.pipelineId, releases[id]?.stageId != stageId else { return }
        updateRelease(id, ["stage_id": .string(stageId)])
        overwriteLocal(entity: Release.entity, id: id, ["status": .string(s.type.rawValue)])
    }

    public func deleteRelease(_ id: String) {
        guard releases[id] != nil else { return }
        submit([Mutation(entity: Release.entity, id: id, kind: "delete")])
    }

    /// Adds issues to a release by hand (skipping ones already in it).
    public func addIssues(_ ids: [String], toRelease release: String) {
        guard releases[release] != nil else { return }
        let have = Set(issueReleases.values.filter { $0.releaseId == release }.map(\.issueId))
        let muts = ids.filter { !have.contains($0) && issues[$0] != nil }.map {
            Mutation(entity: IssueRelease.entity, id: UUID().uuidString.lowercased(), kind: "create", data: ["issue_id": .string($0), "release_id": .string(release)])
        }
        guard !muts.isEmpty else { return }
        submit(muts)
        for m in muts { patchLocal(entity: IssueRelease.entity, id: m.id, ["created_at": .string(Dates.now()), "source": .string("manual")]) }
    }

    public func removeIssue(_ issueId: String, fromRelease release: String) {
        let links = issueReleases.values.filter { $0.issueId == issueId && $0.releaseId == release }
        guard !links.isEmpty else { return }
        submit(links.map { Mutation(entity: IssueRelease.entity, id: $0.id, kind: "delete") })
    }

    @discardableResult
    public func createNote(pipeline: String, title: String?, content: String, releaseIds: [String]) -> String {
        let id = UUID().uuidString.lowercased()
        var data: Row = ["pipeline_id": .string(pipeline), "content": .string(content), "release_ids": .from(releaseIds)]
        if let title, !title.isEmpty { data["title"] = .string(title) }
        submit([Mutation(entity: ReleaseNote.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: ReleaseNote.entity, id: id, ["created_at": .string(Dates.now())])
        return id
    }

    public func updateNote(_ id: String, _ fields: Row) {
        guard releaseNotes[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: ReleaseNote.entity, id: id, kind: "update", data: fields)])
    }

    /// Saves the note sheet: only the fields that changed. The server sends each reader the note
    /// as that reader may see it (generated notes leave out issues the reader can't see), so
    /// saving an untouched body must not write one reader's copy over everyone's.
    @discardableResult
    public func editNote(_ id: String, title: String, content: String, releaseIds: [String]) -> Bool {
        guard let n = releaseNotes[id] else { return false }
        var data: Row = [:]
        let t = title.trimmingCharacters(in: .whitespaces)
        if (t.isEmpty ? nil : t) != n.title { data["title"] = t.isEmpty ? .null : .string(t) }
        if content != n.content { data["content"] = .string(content) }
        if releaseIds != n.releaseIds { data["release_ids"] = .array(releaseIds.map(JSON.string)) }
        guard !data.isEmpty else { return false }
        updateNote(id, data)
        return true
    }

    public func deleteNote(_ id: String) {
        guard releaseNotes[id] != nil else { return }
        submit([Mutation(entity: ReleaseNote.entity, id: id, kind: "delete")])
    }

    // MARK: Grouping (VIEW-59)

    /// Issues by their latest release, pipelines by name and each pipeline's release order;
    /// issues in no release last.
    func releaseSections(_ list: [Issue], showEmpty: Bool) -> [IssueSection] {
        let by = Dictionary(grouping: list) { releases(ofIssue: $0.id).first?.id ?? "" }
        var out: [IssueSection] = []
        for p in activePipelines {
            for r in releases(in: p.id) where by[r.id] != nil || showEmpty {
                out.append(IssueSection(id: "release:" + r.id, title: "\(p.name) · \(r.name)", value: .release(r.id),
                                        issues: by[r.id] ?? [], color: r.stageId.flatMap { releaseStages[$0]?.color }))
            }
        }
        if let none = by[""] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "release:", title: "No release", value: .release(nil), issues: none)) }
        return out
    }
}

/// The pipeline limit an admin set (RLS-07), and how many pipelines are active.
public struct ReleaseSettings: Codable, Equatable, Sendable {
    public var pipelineLimit: Int?
    public var activePipelines: Int
    enum CodingKeys: String, CodingKey { case pipelineLimit = "pipeline_limit", activePipelines = "active_pipelines" }
    public init(pipelineLimit: Int? = nil, activePipelines: Int = 0) {
        self.pipelineLimit = pipelineLimit
        self.activePipelines = activePipelines
    }
    public var atLimit: Bool { pipelineLimit.map { activePipelines >= $0 } ?? false }
}

extension SyncEngine {
    public func releaseSettings() async throws -> ReleaseSettings {
        guard let req = request("/api/releases/settings") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(ReleaseSettings.self, from: try await send(req))
    }

    /// Sets the most pipelines that may be active at once, or none (admins only).
    public func setPipelineLimit(_ limit: Int?) async throws -> ReleaseSettings {
        let body = Data((limit.map { "{\"pipeline_limit\": \($0)}" } ?? "{\"pipeline_limit\": null}").utf8)
        guard let req = request("/api/releases/settings", method: "PUT", body: body) else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(ReleaseSettings.self, from: try await send(req))
    }
}

extension Workspace {
    /// A note's listed issues that this replica has (trashed or unknown ones are skipped), in the note's order.
    public func noteIssues(_ note: ReleaseNote) -> [Issue] {
        note.issueIds.compactMap { issues[$0] }
    }
}
