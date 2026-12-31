import Foundation

/// A tool Tangent imports from (`server/src/imports/mod.rs` `SOURCES`), with what its connect
/// step asks for.
public enum ImportSource: String, CaseIterable, Sendable, Identifiable {
    case jira, jiraCSV = "jira_csv", github, asana, shortcut, linear, csv

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .jira: "Jira"
        case .jiraCSV: "Jira CSV"
        case .github: "GitHub Issues"
        case .asana: "Asana"
        case .shortcut: "Shortcut"
        case .linear: "Linear"
        case .csv: "CSV"
        }
    }

    public var summary: String {
        switch self {
        case .jira: "A project with its epics, labels, comments, estimates and files, via an API token"
        case .jiraCSV: "A Jira export file, without admin rights in Jira; a static copy that links back"
        case .github: "Issues, labels, comments, sub-issues and projects through the GitHub App"
        case .asana: "Tasks with tags, projects, comments, subtasks and dependencies"
        case .shortcut: "Stories with epics, states, story types, estimates and deadlines"
        case .linear: "Teams with history, relations, cycles, projects, initiatives, documents, templates, discussions and views"
        case .csv: "Any tool: fill in Tangent's template (also `tangent-server import-csv`)"
        }
    }

    /// One field of the connect step.
    public struct Field: Sendable, Hashable, Identifiable {
        public var key: String
        public var label: String
        public var placeholder: String
        public var secret: Bool = false
        public var optional: Bool = false
        public var id: String { key }
    }

    /// The fields to fill in. CSV sources also take a file (`needsFile`).
    public var fields: [Field] {
        switch self {
        case .jira: [
            Field(key: "site", label: "Jira site", placeholder: "https://acme.atlassian.net"),
            Field(key: "email", label: "Atlassian email", placeholder: "you@acme.com"),
            Field(key: "token", label: "API token", placeholder: "From id.atlassian.com › Security", secret: true),
            Field(key: "project", label: "Project key", placeholder: "ENG"),
            Field(key: "jql", label: "JQL filter", placeholder: "status != Done (optional)", optional: true),
        ]
        case .jiraCSV: [
            Field(key: "site", label: "Jira site", placeholder: "For links back, e.g. https://acme.atlassian.net", optional: true),
            Field(key: "email", label: "Atlassian email", placeholder: "To copy attachments (optional)", optional: true),
            Field(key: "token", label: "API token", placeholder: "To copy attachments (optional)", secret: true, optional: true),
        ]
        case .github: [
            Field(key: "repos", label: "Repositories", placeholder: "acme/api, acme/web"),
            Field(key: "token", label: "Personal token", placeholder: "Only without the GitHub App (optional)", secret: true, optional: true),
        ]
        case .asana: [
            Field(key: "token", label: "Personal access token", placeholder: "From Asana › My settings › Apps", secret: true),
            Field(key: "workspace", label: "Workspace ID", placeholder: "Your first workspace when blank", optional: true),
        ]
        case .shortcut: [Field(key: "token", label: "API token", placeholder: "From Shortcut › Settings › API tokens", secret: true)]
        case .linear: [
            Field(key: "token", label: "API key", placeholder: "From the source workspace's API settings", secret: true),
            Field(key: "team", label: "Teams", placeholder: "ENG, WEB"),
        ]
        case .csv: []
        }
    }

    public var needsFile: Bool { self == .csv || self == .jiraCSV }

    /// Whether the source has numbers worth keeping (keys such as ENG-12).
    public var hasNumbers: Bool { self != .asana && self != .csv }

    /// The body for `POST /api/imports`, or the first missing required field's label.
    public struct Problem: Error, Equatable, Sendable {
        public var message: String
    }

    public func connectBody(_ values: [String: String], file: String? = nil, filename: String? = nil) -> Result<[String: JSON], Problem> {
        var body: [String: JSON] = ["source": .string(rawValue)]
        for f in fields {
            let v = (values[f.key] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            if v.isEmpty {
                if !f.optional { return .failure(Problem(message: "Enter the \(f.label.lowercased()).")) }
                continue
            }
            if f.key == "repos" {
                body["repos"] = .array(v.split(whereSeparator: { ", \n".contains($0) }).map { .string(String($0)) })
            } else {
                body[f.key] = .string(v)
            }
        }
        if self == .linear, values["shared_tabs"] == "on" {
            body["shared_tabs"] = .bool(true)
        }
        if self == .linear, values["private_team_tabs"] == "on" {
            body["private_team_tabs"] = .bool(true)
        }
        if self == .linear, values["private_views"] == "on" {
            body["private_views"] = .bool(true)
        }
        if self == .linear, values["private_team_project_views"] == "on" {
            body["private_team_project_views"] = .bool(true)
        }
        if self == .linear, body["team"]?.string?.lowercased() == "all" {
            for option in ["private_project_views", "private_initiative_views"] where values[option] == "on" {
                body[option] = .bool(true)
            }
        }
        if self == .linear, let file {
            guard let entries = try? JSONDecoder().decode([String: JSON].self, from: Data(file.utf8)),
                  !entries.isEmpty, entries.allSatisfy({ id, value in
                      !id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
                      (value.string != nil || (value.object?["type"]?.string == "doc" && value.object?["content"]?.array != nil))
                  }) else {
                return .failure(Problem(message: "Choose a JSON file with revision IDs as keys and Markdown text or ProseMirror documents as values."))
            }
            body["revision_bodies"] = .string(file)
        }
        if needsFile {
            guard let file, !file.isEmpty else { return .failure(Problem(message: "Choose the CSV file.")) }
            body["csv"] = .string(file)
            if let filename { body["filename"] = .string(filename) }
        }
        return .success(body)
    }
}

/// What the server says about one import (`GET /api/imports/{id}`).
public struct ImportReview: Decodable, Sendable, Identifiable {
    public struct Person: Decodable, Sendable, Identifiable, Hashable {
        public var id: String
        public var name: String
        public var email: String?
        public var handle: String?
        /// The person's role in the source workspace (admin, member, guest), when it has roles.
        public var role: String?
        public var issues: Int
        public var suggestion: Mapping
        /// A new invitation never grants administrative privileges from another workspace.
        public var invitationLabel: String {
            switch role {
            case "guest": "Invite as guest"
            case "admin", "owner", "member": "Invite as member"
            default: "Invite"
            }
        }

        /// The original role, kept separate from the destination mapping.
        public var roleNote: String? {
            switch role {
            case "admin": "Admin in Linear"
            case "owner": "Owner in Linear"
            case "guest": "Guest in Linear"
            default: nil
            }
        }
    }
    /// A further team the same run brings.
    public struct MoreTeam: Decodable, Sendable, Hashable {
        public var name: String?
        public var key: String?
        public var issues: Int
        public var projects: Int
        public var cycles: Int
        public var views: Int
        public var templates: Int
        /// The team an earlier import made of it, while that import is not undone.
        public struct Earlier: Decodable, Sendable, Hashable { public let id, key, name: String }
        public var earlierTeam: Earlier?
        enum CodingKeys: String, CodingKey { case name, key, issues, projects, cycles, views, templates, earlierTeam = "earlier_team" }
        public init(from d: Decoder) throws {
            let c = try d.container(keyedBy: CodingKeys.self)
            name = try c.decodeIfPresent(String.self, forKey: .name)
            key = try c.decodeIfPresent(String.self, forKey: .key)
            issues = try c.decodeIfPresent(Int.self, forKey: .issues) ?? 0
            projects = try c.decodeIfPresent(Int.self, forKey: .projects) ?? 0
            cycles = try c.decodeIfPresent(Int.self, forKey: .cycles) ?? 0
            views = try c.decodeIfPresent(Int.self, forKey: .views) ?? 0
            templates = try c.decodeIfPresent(Int.self, forKey: .templates) ?? 0
            earlierTeam = try c.decodeIfPresent(Earlier.self, forKey: .earlierTeam)
        }
    }
    /// How a source person is brought in.
    public struct Mapping: Codable, Sendable, Hashable {
        /// member, invite or skip.
        public var action: String
        public var userId: String?
        public var email: String?
        enum CodingKeys: String, CodingKey { case action, userId = "user_id", email }
        public init(action: String, userId: String? = nil, email: String? = nil) { self.action = action; self.userId = userId; self.email = email }
        public static let skip = Mapping(action: "skip")
    }
    public struct Issue: Decodable, Sendable, Identifiable, Hashable {
        public var id: String
        public var key: String?
        public var title: String
        public var state: String?
        public var stateType: String
        public var closed: Bool
        public var stale: Bool
        public var archived: Bool
        public var alreadyImported: Bool
        enum CodingKeys: String, CodingKey { case id, key, title, state, stateType = "state_type", closed, stale, archived, alreadyImported = "already_imported" }
    }
    public struct TeamRef: Decodable, Sendable, Hashable {
        public var key: String?
        public var name: String?
    }

    public struct Schedule: Decodable, Sendable {
        public let enabled: Bool
        public let timezone: String
        public let duration, cooldown, weekday, upcoming: Int
        public let started, completed: Bool

        public var detail: String {
            guard enabled else { return "Cycles off · \(timezone)" }
            let weekdays = Calendar(identifier: .gregorian).weekdaySymbols
            var parts = [ImportPlan.count(duration, "week")]
            if weekdays.indices.contains(weekday) { parts.append("Starts \(weekdays[weekday])") }
            if cooldown > 0 { parts.append("\(cooldown)-week cooldown") }
            parts += ["\(upcoming) upcoming", timezone]
            switch (started, completed) {
            case (true, true): parts.append("Auto-add started and completed issues")
            case (true, false): parts.append("Auto-add started issues")
            case (false, true): parts.append("Auto-add completed issues")
            default: break
            }
            return parts.joined(separator: " · ")
        }
    }

    public struct Workflow: Decodable, Sendable {
        public let schedule: Schedule?
        public let key: String
        public let visibility: String?
        public let memberCount: Int?
        public let parentKey: String?
        public let hierarchyNote: String?
        public let inheritWorkflow: Bool?
        public let inheritEstimates: Bool?
        public var isPrivate: Bool { visibility == "private" || visibility == "restricted" }
        public let statuses: Int
        public let defaultState: String?
        public let triage: Bool
        public let priorityRequired: Bool
        public let scale: String?
        public let extended: Bool
        public let allowZero: Bool
        enum CodingKeys: String, CodingKey {
            case schedule, visibility, memberCount = "member_count"
            case parentKey = "parent_key", hierarchyNote = "hierarchy_note"
            case inheritWorkflow = "inherit_workflow", inheritEstimates = "inherit_estimates"
            case key, statuses, defaultState = "default", triage, priorityRequired = "priority_required", scale, extended, allowZero = "allow_zero"
        }

        public var detail: String {
            var items = [Self.statusCount(statuses)]
            if let defaultState { items.append("Default – \(defaultState)") }
            items.append(triage ? (priorityRequired ? "Triage requires priority" : "Triage on") : "Triage off")
            if let scale {
                let title = scale == "tshirt" ? "T-shirt" : scale.capitalized
                items.append("\(title) estimates" + (extended ? " (extended)" : "") + (allowZero ? " including zero" : ""))
            }
            return items.joined(separator: " · ")
        }

        static func statusCount(_ n: Int) -> String { n == 1 ? "1 status" : "\(n) statuses" }
    }

    /// One kind of thing the source has: how many there are, how many come (or came), and why
    /// the rest stays. Only Linear reports this.
    public struct Coverage: Decodable, Sendable, Identifiable, Equatable {
        public struct Reason: Decodable, Sendable, Hashable {
            public let count: Int
            public let reason: String
        }
        public let kind: String
        public let found: Int
        /// Brought in by this import: planned before the run, done after it.
        public let new: Int
        public let already: Int
        public let leftOut: [Reason]
        public var id: String { kind }
        enum CodingKeys: String, CodingKey { case kind, found, coming, imported, already, leftOut = "left_out" }
        public init(from d: Decoder) throws {
            let c = try d.container(keyedBy: CodingKeys.self)
            kind = try c.decode(String.self, forKey: .kind)
            found = try c.decode(Int.self, forKey: .found)
            new = try c.decodeIfPresent(Int.self, forKey: .imported) ?? c.decodeIfPresent(Int.self, forKey: .coming) ?? 0
            already = try c.decodeIfPresent(Int.self, forKey: .already) ?? 0
            leftOut = try c.decodeIfPresent([Reason].self, forKey: .leftOut) ?? []
        }

        /// "Documents".
        public var title: String { kind.prefix(1).uppercased() + kind.dropFirst() }
        /// "13 of 15", with what an earlier import brought counted as here.
        public var share: String { "\(new + already) of \(found)" }
    }
    public let coverage: [Coverage]
    /// The kinds of which something stays in the source.
    public var incomplete: [Coverage] { coverage.filter { !$0.leftOut.isEmpty } }

    public let workflows: [Workflow]
    public var scheduledTeamIDs: [String] {
        summary.object?["scheduled_teams"]?.array?.compactMap(\.string) ?? []
    }

    public var importedWorkflowLine: String? {
        let count = summaryCount("workflows")
        guard count > 0 else { return nil }
        return "\(Workflow.statusCount(summaryCount("workflow_statuses"))) across \(ImportPlan.count(count, "new team"))"
    }

    public var id: String
    public var source: String
    public var sourceName: String
    public var status: String
    public var createdAt: String
    public var error: String?
    public var suggestedTeam: TeamRef
    public struct TabReview: Decodable, Sendable {
        public struct Tab: Decodable, Sendable, Identifiable {
            public let id, name, kind: String
            public let team, description: String?
            public let board: Bool
            public var teamPage: String? {
                switch kind {
                case "team": "issues"
                case "team_projects": "projects"
                default: nil
                }
            }
        }
        public struct Page: Decodable, Sendable, Identifiable {
            public let id, name, kind: String
        }
        public let tabs: [Tab]
        public let pages: [Page]
    }
    public let tabReview: TabReview?
    public var importedTabIDs: [String] {
        summary.object?["shared_tabs"]?.array?.compactMap(\.string) ?? []
    }
    public var moreTeams: [MoreTeam]
    public var teamId: String?
    public var team: TeamRef?
    public var createdTeam: Bool
    public var counts: [String: Int]
    public var people: [Person]
    public var issues: [Issue]
    public var warnings: [String]
    public var summary: JSON
    public var canUndo: Bool
    public var undoUntil: String?
    public var undoneAt: String?

    enum CodingKeys: String, CodingKey {
        case id, source, sourceName = "source_name", status, createdAt = "created_at", error, suggestedTeam = "suggested_team", moreTeams = "more_teams", teamId = "team_id", team, createdTeam = "created_team",
             tabReview = "tab_review", coverage, counts, people, issues, workflows, warnings, summary, canUndo = "can_undo", undoUntil = "undo_until", undoneAt = "undone_at"
    }

    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        source = try c.decode(String.self, forKey: .source)
        sourceName = try c.decodeIfPresent(String.self, forKey: .sourceName) ?? source
        status = try c.decode(String.self, forKey: .status)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        error = try c.decodeIfPresent(String.self, forKey: .error)
        suggestedTeam = try c.decodeIfPresent(TeamRef.self, forKey: .suggestedTeam) ?? TeamRef()
        tabReview = try c.decodeIfPresent(TabReview.self, forKey: .tabReview)
        workflows = try c.decodeIfPresent([Workflow].self, forKey: .workflows) ?? []
        coverage = try c.decodeIfPresent([Coverage].self, forKey: .coverage) ?? []
        moreTeams = try c.decodeIfPresent([MoreTeam].self, forKey: .moreTeams) ?? []
        teamId = try c.decodeIfPresent(String.self, forKey: .teamId)
        team = try c.decodeIfPresent(TeamRef.self, forKey: .team)
        createdTeam = try c.decodeIfPresent(Bool.self, forKey: .createdTeam) ?? false
        counts = try c.decodeIfPresent([String: Int].self, forKey: .counts) ?? [:]
        people = try c.decodeIfPresent([Person].self, forKey: .people) ?? []
        issues = try c.decodeIfPresent([Issue].self, forKey: .issues) ?? []
        warnings = try c.decodeIfPresent([String].self, forKey: .warnings) ?? []
        summary = try c.decodeIfPresent(JSON.self, forKey: .summary) ?? .null
        canUndo = try c.decodeIfPresent(Bool.self, forKey: .canUndo) ?? false
        undoUntil = try c.decodeIfPresent(String.self, forKey: .undoUntil)
        undoneAt = try c.decodeIfPresent(String.self, forKey: .undoneAt)
    }

    public func count(_ key: String) -> Int { counts[key] ?? 0 }
    public func summaryCount(_ key: String) -> Int { summary.object?[key]?.int ?? 0 }

    public var workspaceViewNote: String? {
        let n = count("workspace_views") - count("initiative_views")
        guard n > 0 else { return nil }
        return "Includes \(ImportPlan.count(n, "shared workspace view")). Results are limited to the destination teams."
    }

    public var initiativeViewNote: String? {
        let n = count("initiative_views")
        guard n > 0 else { return nil }
        return "Up to \(ImportPlan.count(n, "shared initiative view")). Each view can show existing and future initiatives you can access across this workspace."
    }

    public var importedInitiativeViewIDs: [String] {
        summary.object?["initiative_views"]?.array?.compactMap(\.string) ?? []
    }

    public var projectViewNote: String? {
        let n = count("project_views")
        guard n > 0 else { return nil }
        return "Up to \(ImportPlan.count(n, "shared project view")) with matching filters and saved layouts"
    }

    public var importedProjectViewIDs: [String] {
        summary.object?["project_views"]?.array?.compactMap(\.string) ?? []
    }

    public var boardNote: String? {
        let n = count("shared_boards")
        guard n > 0 else { return nil }
        return "\(ImportPlan.count(n, "shared board")) with saved display settings. Personal changes to shared views stay in Linear."
    }

    public var importedBoardIDs: [String] {
        summary.object?["shared_boards"]?.array?.compactMap(\.string) ?? []
    }

    public var privateViewNote: String? {
        let n = count("private_views")
        guard n > 0 else { return nil }
        let projects = count("private_project_views")
        let initiatives = count("private_initiative_views")
        let parts = [projects > 0 ? ImportPlan.count(projects, "project view") : nil,
                     initiatives > 0 ? ImportPlan.count(initiatives, "initiative view") : nil].compactMap { $0 }
        let types = parts.isEmpty ? "" : ", including " + parts.joined(separator: " and ")
        let tabs = count("private_team_tabs")
        let placement = tabs > 0 ? " \(ImportPlan.count(tabs, "personal team tab")) will appear only for the owner." : ""
        return "\(ImportPlan.count(n, "private view"))\(types).\(placement) Only owners with matching email addresses can receive them."
    }

    public var privateViewOutcome: String? {
        let parts = [("private_views", "imported"), ("pending_private_views", "awaiting sign-up"), ("skipped_private_views", "skipped")]
            .compactMap { key, label in
                summaryCount(key) > 0 ? "\(summaryCount(key)) \(label)" : nil
            }
        return parts.isEmpty ? nil : "Private views · " + parts.joined(separator: ", ")
    }

    public var importedViewsLine: String? {
        let total = summaryCount("views") - summaryCount("private_views") - importedTabIDs.count
        guard total > 0 else { return nil }
        let shared = summaryCount("workspace_views")
        guard shared > 0, shared <= total else { return ImportPlan.count(total, "view") }
        let workspace = ImportPlan.count(shared, "workspace view")
        return total == shared ? workspace : "\(ImportPlan.count(total - shared, "team view")) and \(workspace)"
    }

    /// "Also brings Web (WEB): 1 issue, 1 project, …": the further teams of a review.
    public var teamsLine: String? {
        guard !moreTeams.isEmpty else { return nil }
        let parts = moreTeams.map { t -> String in
            let what = [ImportPlan.count(t.issues, "issue"), t.projects > 0 ? ImportPlan.count(t.projects, "project") : nil, t.cycles > 0 ? ImportPlan.count(t.cycles, "cycle") : nil, t.views > 0 ? ImportPlan.count(t.views, "view") : nil,
                        t.templates > 0 ? ImportPlan.count(t.templates, "template") : nil].compactMap { $0 }
            return "\(t.name ?? t.key ?? "a team") (\(t.key ?? "")): \(what.joined(separator: ", "))"
        }
        return "Also brings \(parts.joined(separator: "; ")), each into a new team"
    }

    /// "Teams: Platform (3 issues), Web (1 issue)" after a run that brought several teams.
    public var doneTeamsLine: String? {
        guard let teams = summary.object?["teams"]?.array, teams.count > 1 else { return nil }
        let parts = teams.compactMap { t -> String? in
            guard let o = t.object else { return nil }
            return "\(o["name"]?.string ?? o["key"]?.string ?? "Team") (\(ImportPlan.count(o["issues"]?.int ?? 0, "issue")))"
        }
        return "Teams: " + parts.joined(separator: ", ")
    }

    public var destinationLabel: String {
        if let count = summary.object?["teams"]?.array?.count, count > 1 { return "\(count) teams" }
        return team?.name ?? "a team"
    }

    /// Page versions, discussion comments and initiative updates a run brought.
    public var discussionLines: [String] {
        [
            summaryCount("document_versions") > 0 ? "\(summaryCount("document_versions")) earlier page version\(summaryCount("document_versions") == 1 ? "" : "s")" : nil,
            summaryCount("discussion_comments") > 0 ? ImportPlan.count(summaryCount("discussion_comments"), "discussion comment") : nil,
            summaryCount("initiative_updates") > 0 ? ImportPlan.count(summaryCount("initiative_updates"), "initiative update") : nil,
        ].compactMap { $0 }
    }

    /// What a finished run brought in, for Recent imports: "1 issue", "12 issues, 3 already there".
    public var resultParts: [String] {
        var parts = [ImportPlan.count(summaryCount("issues"), "issue")]
        if summaryCount("templates") > 0 { parts.append(ImportPlan.count(summaryCount("templates"), "template")) }
        let existing = summaryCount("skipped_existing")
        if existing > 0 { parts.append("\(existing) already there") }
        return parts
    }
}

/// The guided import: connect, team, review, issues, people, confirm. Pure state, so the
/// rules are tested without a server; the app drives it through `ImportsAPI`.
public struct ImportPlan: Sendable {
    public enum Step: Int, CaseIterable, Sendable, Comparable {
        case connect, team, review, issues, people, confirm, done
        public var title: String {
            switch self {
            case .connect: "Connect"
            case .team: "Team"
            case .review: "Review"
            case .issues: "Issues"
            case .people: "People"
            case .confirm: "Confirm"
            case .done: "Done"
            }
        }
        public static func < (a: Step, b: Step) -> Bool { a.rawValue < b.rawValue }
    }
    public enum Include: String, CaseIterable, Sendable { case open, all }
    public enum Stale: String, CaseIterable, Sendable { case archive, skip, keep }

    public var source: ImportSource
    public var step: Step = .connect
    public let sessionId = UUID()
    public var values: [String: String] = [:] {
        didSet {
            if oldValue["token"] != values["token"] || oldValue["base_url"] != values["base_url"] {
                clearLinearTeams()
            } else if oldValue["team"] != values["team"], !includesAllLinearTeams {
                clearPrivateWorkspaceViews()
            }
        }
    }

    public struct LinearTeam: Decodable, Identifiable, Sendable, Equatable {
        public let id: String
        public let name: String
        public let key: String
        public var visibility: String?
        public var accessLabel: String? {
            switch visibility {
            case "private": "Private"
            case "restricted": "Restricted"
            default: nil
            }
        }
    }
    public private(set) var linearTeams: [LinearTeam]?
    public private(set) var selectedTeams: Set<String> = []

    public var includesAllLinearTeams: Bool {
        guard source == .linear else { return false }
        if let linearTeams {
            return !linearTeams.isEmpty && linearTeams.allSatisfy { selectedTeams.contains($0.id) }
        }
        return values["team"]?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() == "all"
    }

    private mutating func clearPrivateWorkspaceViews() {
        values.removeValue(forKey: "private_project_views")
        values.removeValue(forKey: "private_initiative_views")
    }

    public mutating func clearLinearTeams() {
        values.removeValue(forKey: "shared_tabs")
        values.removeValue(forKey: "private_team_tabs")
        tabTargets = [:]
        values.removeValue(forKey: "private_team_project_views")
        clearPrivateWorkspaceViews()
        linearTeams = nil
        selectedTeams = []
    }

    public mutating func loadedLinearTeams(_ teams: [LinearTeam]) {
        selectedTeams.formIntersection(teams.map(\.id))
        linearTeams = teams
        values.removeValue(forKey: "team")
        if !includesAllLinearTeams { clearPrivateWorkspaceViews() }
    }

    public mutating func selectTeam(_ id: String, selected: Bool) {
        if selected { selectedTeams.insert(id) } else {
            selectedTeams.remove(id)
            clearPrivateWorkspaceViews()
        }
    }

    public mutating func selectAllTeams(_ selected: Bool) {
        selectedTeams = selected ? Set(linearTeams?.map(\.id) ?? []) : []
        if !selected { clearPrivateWorkspaceViews() }
    }

    public var needsTeamList: Bool {
        source == .linear && linearTeams == nil && (values["team"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    public func connectionBody() -> Result<[String: JSON], ImportSource.Problem> {
        var fields = values
        var ids: [String] = []
        if source == .linear, let teams = linearTeams {
            ids = teams.filter { selectedTeams.contains($0.id) }.map(\.id)
            guard !ids.isEmpty else { return .failure(.init(message: "Select at least one team.")) }
            fields["team"] = ids.count == teams.count ? "all" : "selected"
        }
        return source.connectBody(fields, file: file, filename: filename).map { body in
            var result = body
            if !ids.isEmpty { result["team_ids"] = .array(ids.map(JSON.string)) }
            for key in ["base_url", "uploads_url"] {
                if let value = values[key], !value.isEmpty { result[key] = .string(value) }
            }
            return result
        }
    }

    public struct Destination: Sendable, Equatable {
        public var name: String
        public var key: String
        /// The existing team it goes into. Without one it becomes a new team.
        public var teamId: String?
        public init(name: String, key: String, teamId: String? = nil) { self.name = name; self.key = key; self.teamId = teamId }
        var normalizedKey: String { key.trimmingCharacters(in: .whitespacesAndNewlines).uppercased() }
        var body: JSON {
            if let teamId { return ["team_id": .string(teamId)] }
            return ["new_team": ["name": .string(name.trimmingCharacters(in: .whitespacesAndNewlines)), "key": .string(normalizedKey)]]
        }
    }
    public var extraDestinations: [String: Destination] = [:]

    /// Add a further source team to the team an earlier import made of it, or to a new one.
    public mutating func continueEarlier(_ source: String, _ on: Bool) {
        guard let earlier = review?.moreTeams.first(where: { $0.key == source })?.earlierTeam else { return }
        extraDestinations[source]?.teamId = on ? earlier.id : nil
    }

    /// The existing teams further source teams go into, by source key.
    public var existingDestinations: [String: String] { extraDestinations.compactMapValues(\.teamId) }

    // MARK: Invitations

    /// The addresses that get an invitation: at most these, because only people named in what is
    /// imported are invited.
    public var invitations: Set<String> {
        Set(mapping.values.filter { $0.action == "invite" }.compactMap { $0.email?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() }.filter { !$0.isEmpty })
    }

    /// People switched off by `inviteNobody`, so that switching back on restores the same choice.
    private var uninvited: [String: ImportReview.Mapping] = [:]
    public var canInviteAgain: Bool { !uninvited.isEmpty }

    /// Nobody gets an invitation. Those people keep their names on what they wrote.
    public mutating func inviteNobody() {
        for (id, choice) in mapping where choice.action == "invite" {
            uninvited[id] = choice
            mapping[id] = .skip
        }
    }

    public mutating func inviteAgain() {
        for (id, choice) in uninvited where mapping[id]?.action == "skip" { mapping[id] = choice }
        uninvited = [:]
    }

    public static func invitationLine(_ n: Int) -> String {
        n == 0 ? "Nobody will be invited" : "Up to \(n) \(n == 1 ? "person" : "people") will be invited by email"
    }

    /// Preserve original keys where possible, including those of teams later in the list.
    public mutating func suggestLinearDestinations(usedKeys: Set<String>) {
        guard source == .linear, let review else { return }
        var used = usedKeys
        let reserved = Set(review.moreTeams.compactMap { $0.key?.uppercased() })
        func available(_ source: String) -> String {
            let normalized = source.uppercased().filter { $0.isASCII && ($0.isLetter || $0.isNumber) }
            let base = String((normalized.isEmpty ? "TEAM" : normalized).prefix(7))
            var key = base
            var n = 1
            while used.contains(key) || (key != source.uppercased() && reserved.contains(key)) {
                n += 1
                key = String(base.prefix(max(0, 7 - String(n).count))) + String(n)
            }
            used.insert(key)
            return key
        }
        newTeamKey = available(review.suggestedTeam.key ?? "")
        for team in review.moreTeams {
            guard let source = team.key else { continue }
            // An import that runs again goes on where the last one put this team.
            extraDestinations[source] = team.earlierTeam.map { Destination(name: $0.name, key: $0.key, teamId: $0.id) }
                ?? Destination(name: team.name ?? source, key: available(source))
        }
    }

    public var file: String?
    public var filename: String?
    public var review: ImportReview?
    /// An existing team, or nil for a new one named below.
    public var teamId: String?
    public var requiresPrivateTeam: Bool {
        guard let review else { return false }
        return review.workflows.contains { $0.key == review.suggestedTeam.key && $0.isPrivate }
    }
    public var newTeamName = ""
    public var newTeamKey = ""
    public var include: Include = .all
    public var stale: Stale = .archive
    public var archiveClosed = false
    /// Issues left out by hand (source ids).
    public var excluded: Set<String> = []
    public var mapping: [String: ImportReview.Mapping] = [:]
    public private(set) var tabTargets: [String: String] = [:]

    /// Only explicit page choices enter the request. The server also checks these
    /// against the original review and resolves each source ID inside the import.
    @discardableResult public mutating func placeTab(_ id: String, on page: String?) -> Bool {
        guard let catalog = review?.tabReview, let tab = catalog.tabs.first(where: { $0.id == id }) else { return false }
        if let page {
            guard tab.teamPage != nil ? page == tab.kind : catalog.pages.contains(where: { $0.id == page && $0.kind == tab.kind }) else {
                return false
            }
        }
        tabTargets[id] = page
        return true
    }

    public func tabDestination(_ tab: ImportReview.TabReview.Tab, teamName: String) -> String? {
        guard let target = tabTargets[tab.id] else { return nil }
        if let key = tab.team {
            let name = key == review?.suggestedTeam.key ? teamName : extraDestinations[key]?.name ?? key
            return "\(name) \(tab.teamPage ?? "issues")"
        }
        return review?.tabReview?.pages.first { $0.id == target }?.name
    }

    public var keepNumbers = false
    public var migrationLabel = true

    public init(source: ImportSource) { self.source = source }

    /// After connecting: keep the review, suggest a new team from the source and take each
    /// person's suggested mapping.
    public mutating func received(_ r: ImportReview) {
        if source == .linear, let previous = review, previous.id != r.id {
            // A fresh connection can refer to a different workspace.
            tabTargets = [:]
            teamId = nil
            newTeamName = ""
            newTeamKey = ""
            extraDestinations = [:]
            excluded = []
            mapping = [:]
            uninvited = [:]
        }
        review = r
        for team in r.moreTeams {
            if let key = team.key, extraDestinations[key] == nil {
                extraDestinations[key] = Destination(name: team.name ?? key, key: key)
            }
        }
        if newTeamName.isEmpty { newTeamName = r.suggestedTeam.name ?? "" }
        if newTeamKey.isEmpty { newTeamKey = (r.suggestedTeam.key ?? "").uppercased() }
        for p in r.people where mapping[p.id] == nil { mapping[p.id] = p.suggestion }
        // Issues an earlier import into the chosen team brought in are left out.
        excluded.formUnion(r.issues.filter(\.alreadyImported).map(\.id))
    }

    /// Whether the issue goes in with the current choices.
    public func includes(_ i: ImportReview.Issue) -> Bool {
        if excluded.contains(i.id) || i.alreadyImported { return false }
        if include == .open && i.closed { return false }
        if stale == .skip && i.stale { return false }
        return true
    }

    /// Whether an included issue lands in the archive.
    public func archives(_ i: ImportReview.Issue) -> Bool {
        i.archived || (i.stale && stale == .archive) || (i.closed && archiveClosed)
    }

    public var chosen: [ImportReview.Issue] { (review?.issues ?? []).filter(includes) }

    /// Keeping numbers needs a new or empty team (`emptyTeam` says whether the chosen one is).
    public func canKeepNumbers(emptyTeam: Bool) -> Bool { source.hasNumbers && (teamId == nil || emptyTeam) }

    /// What stops the current step from going on, if anything.
    public func blocker(teamKeys: Set<String> = []) -> String? {
        switch step {
        case .team:
            var used = teamKeys
            var destinations = teamId == nil ? [Destination(name: newTeamName, key: newTeamKey)] : []
            destinations += review?.moreTeams.compactMap { team in team.key.flatMap { extraDestinations[$0] } }.filter { $0.teamId == nil } ?? []
            for destination in destinations {
                let key = destination.normalizedKey
                if destination.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return "Name the new team." }
                if key.isEmpty || key.count > 7 || !key.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber) }) { return "A team key is 1-7 letters or digits." }
                if !used.insert(key).inserted { return "Another team uses \(key)." }
            }
            return nil
        case .issues:
            // A second import may bring only what the first left out: documents, projects, labels.
            let others = review?.coverage.contains { $0.kind != "issues" && $0.new > 0 } == true
            return chosen.isEmpty && !others ? "Choose at least one issue." : nil
        case .people:
            for (pid, m) in mapping where m.action == "invite" && !(m.email ?? "").contains("@") {
                return "Enter an email for \(review?.people.first { $0.id == pid }?.name ?? "everyone you invite")."
            }
            return nil
        default: return nil
        }
    }

    /// GitHub: the repositories picked so far (the `repos` field, comma-separated).
    public var repos: [String] {
        (values["repos"] ?? "").split(whereSeparator: { ", \n".contains($0) }).map(String.init)
    }

    /// GitHub: pick or unpick a repository the installed App covers.
    public mutating func toggleRepo(_ fullName: String) {
        var list = repos
        if let i = list.firstIndex(where: { $0.lowercased() == fullName.lowercased() }) { list.remove(at: i) } else { list.append(fullName) }
        values["repos"] = list.joined(separator: ", ")
    }

    public mutating func next() { if let s = Step(rawValue: step.rawValue + 1) { step = s } }
    public mutating func back() {
        guard step > .connect, step < .done, let previous = Step(rawValue: step.rawValue - 1) else { return }
        if previous == .team { tabTargets = [:] }
        step = previous
    }

    /// The body for `POST /api/imports/{id}/run`.
    public func runBody() -> [String: JSON] {
        var body: [String: JSON] = [
            "include": .string(include.rawValue), "stale": .string(stale.rawValue), "closed": .string(archiveClosed ? "archive" : "keep"),
            "keep_numbers": .bool(keepNumbers), "migration_label": .bool(migrationLabel),
            "issue_ids": .array(chosen.map { .string($0.id) }),
        ]
        if let teamId { body["team_id"] = .string(teamId) } else {
            body["new_team"] = ["name": .string(newTeamName.trimmingCharacters(in: .whitespaces)), "key": .string(newTeamKey.trimmingCharacters(in: .whitespaces).uppercased())]
        }
        if !tabTargets.isEmpty {
            body["tab_targets"] = .object(tabTargets.mapValues(JSON.string))
        }
        if !extraDestinations.isEmpty {
            body["more_teams"] = .object(extraDestinations.mapValues(\.body))
        }
        var users: [String: JSON] = [:]
        for (pid, m) in mapping {
            var o: [String: JSON] = ["action": .string(m.action)]
            if let u = m.userId { o["user_id"] = .string(u) }
            if let e = m.email { o["email"] = .string(e) }
            users[pid] = .object(o)
        }
        body["users"] = .object(users)
        return body
    }

    /// "1 issue", "3 issues".
    public static func count(_ n: Int, _ noun: String) -> String { "\(n) \(noun)\(n == 1 ? "" : "s")" }

    /// "3 of 12 issues will be imported", "1 of 1 issue will be imported".
    public static func chosenLine(chosen: Int, of total: Int) -> String {
        "\(chosen) of \(count(total, "issue")) will be imported"
    }

    private func newDestination(_ key: String) -> Destination? {
        if key == review?.suggestedTeam.key {
            return teamId == nil ? Destination(name: newTeamName, key: newTeamKey) : nil
        }
        return extraDestinations[key].flatMap { $0.teamId == nil ? $0 : nil }
    }

    public func linksParent(_ flow: ImportReview.Workflow) -> Bool {
        newDestination(flow.key) != nil && flow.parentKey.flatMap(newDestination) != nil
    }

    public func hierarchyLine(_ flow: ImportReview.Workflow) -> String? {
        guard newDestination(flow.key) != nil else { return nil }
        if let note = flow.hierarchyNote { return "Separate team · \(note)" }
        guard let key = flow.parentKey else { return nil }
        guard let parent = newDestination(key) else { return "Separate team · Existing parent stays unchanged" }
        var shared = ["cycle schedule"]
        if flow.inheritWorkflow == true { shared.append("statuses") }
        if flow.inheritEstimates == true { shared.append("estimates") }
        return "Sub-team of \(parent.name) (\(parent.normalizedKey)) · Shares \(shared.formatted(.list(type: .and)))"
    }

    /// One line per thing the confirm step will do.
    public func confirmLines(teamName: String) -> [String] {
        let issues = chosen
        let first = teamId == nil ? "a new team, \(newTeamName) (\(newTeamKey.uppercased()))" : teamName
        let others = review?.moreTeams.compactMap { t -> String? in
            guard let source = t.key, let target = extraDestinations[source] else { return t.name ?? t.key }
            return "\(target.name) (\(target.normalizedKey))"
        } ?? []
        let primary = teamId == nil ? "\(newTeamName) (\(newTeamKey.uppercased()))" : teamName
        let destinations = others.isEmpty ? first : ([primary] + others).formatted(.list(type: .and))
        var lines = ["\(Self.count(issues.count, "issue")) into \(destinations)"]
        if let review {
            for flow in review.workflows {
                if let line = hierarchyLine(flow), let child = newDestination(flow.key) {
                    lines.append("\(child.name) · \(line)")
                }
                guard flow.isPrivate else { continue }
                if flow.key == review.suggestedTeam.key && teamId != nil {
                    lines.append("Keep the current members of the private team \(teamName)")
                } else {
                    let name = flow.key == review.suggestedTeam.key ? newTeamName : extraDestinations[flow.key]?.name ?? flow.key
                    if flow.visibility == "restricted" && linksParent(flow) {
                        lines.append("Parent team members can find and join \(name)")
                    } else {
                        lines.append("Create \(name) as a private team")
                    }
                }
            }
        }
        let archived = issues.filter(archives).count
        if archived > 0 { lines.append("\(archived) straight to the archive") }
        // Invitations have their own line and switch on this step.
        let members = mapping.values.filter { $0.action == "member" }.count
        let outside = mapping.values.filter { $0.action == "skip" }.count
        lines.append("\(members) matched to members, \(outside) kept as outside authors")
        if let r = review {
            for (k, word) in [("projects", "project"), ("cycles", "cycle"), ("documents", "document")] where r.count(k) > 0 {
                lines.append(Self.count(r.count(k), word))
            }
            if r.count("views") > 0 {
                lines.append("Up to \(Self.count(r.count("views"), "view")) with matching filters")
            }
        }
        if let review, !review.workflows.isEmpty {
            let new = review.workflows.filter { teamId == nil || $0.key != review.suggestedTeam.key }
            if !new.isEmpty {
                let count = new.reduce(0) { $0 + $1.statuses }
                lines.append("\(ImportReview.Workflow.statusCount(count)) across \(Self.count(new.count, "new team"))")
            }
            let scheduled = new.filter { $0.schedule?.enabled == true && !linksParent($0) }
            if !scheduled.isEmpty {
                lines.append("Resume cycle scheduling for " + Self.count(scheduled.count, "new team"))
            }
            if teamId != nil {
                lines.append("Keep the existing workflow in \(teamName)")
                if review.workflows.first(where: { $0.key == review.suggestedTeam.key })?.schedule != nil {
                    lines.append("Keep the existing cycle schedule in \(teamName)")
                }
            }
        }
        for tab in review?.tabReview?.tabs ?? [] {
            if let page = tabDestination(tab, teamName: teamName) {
                lines.append("Share “\(tab.name)” on \(page)")
            }
        }
        if let note = review?.projectViewNote { lines.append(note) }
        if let note = review?.initiativeViewNote { lines.append(note) }
        if let note = review?.boardNote { lines.append(note) }
        if let note = review?.privateViewNote { lines.append(note) }
        if let count = review?.count("templates"), count > 0 {
            lines.append("Up to \(Self.count(count, "team template")) with matching presets")
        }
        if migrationLabel {
            let nested = review?.workflows.contains(where: linksParent) == true
            lines.append(nested ? "Imported labels include the sub-team key when names conflict" : "Every issue labelled Imported")
        }
        if keepNumbers { lines.append("Source numbers kept") }
        return lines
    }
}

/// HTTP calls behind Settings › Import (admins).
public enum ImportsAPI {
    public struct Listing: Decodable, Sendable {
        public var imports: [ImportReview]
        public var undoDays: Int
        enum CodingKeys: String, CodingKey { case imports, undoDays = "undo_days" }
    }

    public static func list(_ c: ServerConfig, session: URLSession = .shared) async throws -> Listing {
        try JSONDecoder().decode(Listing.self, from: try await Membership.send(c.url, "/api/imports", method: "GET", body: nil, token: c.token, session: session))
    }

    public static func linearTeams(_ c: ServerConfig, key: String, base: String?, session: URLSession = .shared) async throws -> [ImportPlan.LinearTeam] {
        struct Response: Decodable { let teams: [ImportPlan.LinearTeam] }
        var body = ["token": key]
        if let base { body["base_url"] = base }
        let data = try await Membership.send(c.url, "/api/imports/linear/teams", method: "POST", body: JSONEncoder().encode(body), token: c.token, session: session)
        return try JSONDecoder().decode(Response.self, from: data).teams
    }

    public static func connect(_ c: ServerConfig, body: [String: JSON], session: URLSession = .shared) async throws -> ImportReview {
        let data = try JSONEncoder().encode(JSON.object(body))
        return try JSONDecoder().decode(ImportReview.self, from: try await Membership.send(c.url, "/api/imports", method: "POST", body: data, token: c.token, session: session))
    }

    /// The review again, marking what an earlier import into `teamId` brought in.
    /// `more`: the existing teams further source teams go into, by source key.
    public static func review(_ c: ServerConfig, id: String, teamId: String?, more: [String: String] = [:], session: URLSession = .shared) async throws -> ImportReview {
        var parts = teamId.map { ["team_id=\($0)"] } ?? []
        if !more.isEmpty { parts.append("more_teams=" + more.sorted { $0.key < $1.key }.map { "\($0.key):\($0.value)" }.joined(separator: ",")) }
        let q = parts.isEmpty ? "" : "?" + parts.joined(separator: "&")
        return try JSONDecoder().decode(ImportReview.self, from: try await Membership.send(c.url, "/api/imports/\(id)\(q)", method: "GET", body: nil, token: c.token, session: session))
    }

    public static func run(_ c: ServerConfig, id: String, body: [String: JSON], session: URLSession = .shared) async throws -> ImportReview {
        let data = try JSONEncoder().encode(JSON.object(body))
        return try JSONDecoder().decode(ImportReview.self, from: try await Membership.send(c.url, "/api/imports/\(id)/run", method: "POST", body: data, token: c.token, session: session))
    }

    public static func undo(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> ImportReview {
        try JSONDecoder().decode(ImportReview.self, from: try await Membership.send(c.url, "/api/imports/\(id)/undo", method: "POST", body: Data("{}".utf8), token: c.token, session: session))
    }

    public struct HistoryEntry: Decodable, Sendable, Hashable {
        public var at: String
        public var actor: String?
        public var text: String
    }

    /// The source tool's history of an imported issue, oldest first.
    public static func history(_ c: ServerConfig, issueId: String, session: URLSession = .shared) async throws -> [HistoryEntry] {
        struct R: Decodable { var entries: [HistoryEntry] }
        return try JSONDecoder().decode(R.self, from: try await Membership.send(c.url, "/api/issues/\(issueId)/imported-history", method: "GET", body: nil, token: c.token, session: session)).entries
    }
}
