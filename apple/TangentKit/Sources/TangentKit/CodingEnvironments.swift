import Foundation

public struct CodingVariable: Codable, Sendable, Equatable {
    public var name: String
    /// Absent for a redacted secret. Send nil to retain its stored value.
    public var value: String?
    public var secret: Bool
    public init(name: String = "", value: String? = "", secret: Bool = false) {
        self.name = name
        self.value = value
        self.secret = secret
    }

    public enum ImportError: LocalizedError {
        case invalid(Int), duplicate(Int), empty
        public var errorDescription: String? {
            switch self {
            case .invalid(let n): "Check the name and value on line \(n)."
            case .duplicate(let n): "Line \(n) repeats a variable already in this environment."
            case .empty: "Paste one NAME=value pair per line."
            }
        }
    }

    /// Parse literal single-line assignments only. No interpolation or shell evaluation.
    public static func parse(_ text: String, existing: [Self]) throws -> [Self] {
        var seen = Set(existing.map(\.name))
        var entries: [Self] = []
        for (i, raw) in text.replacingOccurrences(of: "\r\n", with: "\n").components(separatedBy: "\n").enumerated() {
            var line = raw.trimmingCharacters(in: .whitespaces)
            if line.isEmpty || line.hasPrefix("#") { continue }
            if line.hasPrefix("export ") { line.removeFirst(7) }
            guard let equals = line.firstIndex(of: "=") else { throw ImportError.invalid(i + 1) }
            let name = line[..<equals].trimmingCharacters(in: .whitespaces)
            guard name.range(of: "^[A-Za-z_][A-Za-z0-9_]*$", options: .regularExpression) != nil else { throw ImportError.invalid(i + 1) }
            guard seen.insert(name).inserted else { throw ImportError.duplicate(i + 1) }
            var value = line[line.index(after: equals)...].trimmingCharacters(in: .whitespaces)
            if let quote = value.first, quote == "'" || quote == "\"" {
                guard let end = value.dropFirst().firstIndex(of: quote) else { throw ImportError.invalid(i + 1) }
                let tail = value[value.index(after: end)...].trimmingCharacters(in: .whitespaces)
                guard tail.isEmpty || tail.hasPrefix("#") else { throw ImportError.invalid(i + 1) }
                value = String(value[value.index(after: value.startIndex)..<end])
            } else if let comment = value.range(of: " #") {
                value = value[..<comment.lowerBound].trimmingCharacters(in: .whitespaces)
            }
            entries.append(Self(name: name, value: value))
        }
        if entries.isEmpty { throw ImportError.empty }
        return entries
    }
}

public struct CodingFile: Codable, Sendable {
    public var path = ""
    public var contents = ""
    public init() {}
}

public struct CodingEnvironment: Codable, Identifiable, Sendable {
    public struct Config: Codable, Sendable {
        public var runtime = ""
        public var extraRuntimes: [String]?
        public var selectedRuntimes: [String] { [runtime] + (extraRuntimes ?? []) }

        public func availableRuntimes(_ options: [String], replacing current: String? = nil) -> [String] {
            let used = Set(selectedRuntimes.filter { $0 != current }.map { $0.prefix { $0 != ":" } })
            return options.filter { !used.contains($0.prefix { $0 != ":" }) }
        }

        public mutating func addRuntime(_ image: String, available: [String]) {
            guard availableRuntimes(available).contains(image) else { return }
            extraRuntimes = (extraRuntimes ?? []) + [image]
        }
        public var services: [String] = []
        public var size = "small"
        public var agent = "auto"
        public var model = ""
        public var variables: [CodingVariable] = []
        public var files: [CodingFile] = []
        // Older servers omit this field. Never opt an existing script into extra installs.
        public var autoInstall: Bool? = true
        public var repositorySkills: Bool? = false
        enum CodingKeys: String, CodingKey {
            case runtime, services, size, agent, model, variables, files, prepare, guidance
            case extraRuntimes = "extra_runtimes"
            case autoInstall = "auto_install"
            case repositorySkills = "repository_skills"
        }
        public var prepare = ""
        public var guidance = ""
    }
    public var id = ""
    public var repo: String
    public var revision = 0
    public var state = ""
    public var archived = false
    public var owners: [String]?
    public var config = Config()
    public init(repo: String, runtime: String) {
        self.repo = repo
        config.runtime = runtime
    }
}

public struct CodingDetection: Decodable, Sendable {
    public struct Plan: Decodable, Sendable {
        public var manifest: String
        public var runtimes: [String]
        public var command: String
        public var warning: String?
        public var version: String?
        public var source: String?

        public var runtimeRequirement: String? {
            guard let version, !version.isEmpty, let source, !source.isEmpty else { return nil }
            return "Required version \(version) (\(source)). Refresh checks the installed version."
        }
    }

    public var plans: [Plan]

    public func plan(for runtime: String) -> Plan? {
        plans.first { $0.runtimes.contains(runtime) }
    }

    public func recommended(current: String, available: [String]) -> String {
        if plan(for: current) != nil { return current }
        let preferred = plans.filter { $0.warning == nil }.flatMap(\.runtimes)
        return preferred.first(where: available.contains) ?? plans.flatMap(\.runtimes).first(where: available.contains) ?? current
    }

    public func problem(for selected: [String]) -> String? {
        guard let first = selected.first else { return "Choose a runtime." }
        var matched = false
        for image in selected {
            let tool = image.prefix { $0 != ":" }
            guard plans.contains(where: { $0.runtimes.first?.prefix { $0 != ":" } == tool }) else { continue }
            matched = true
            if let problem = problem(for: image) { return problem }
        }
        return matched ? nil : problem(for: first)
    }

    public func suggestedExtras(for config: CodingEnvironment.Config, available: [String]) -> [String] {
        let options = config.availableRuntimes(available)
        return plans.compactMap { plan in
            guard plan.warning == nil else { return nil }
            return plan.runtimes.first(where: options.contains)
        }
    }

    public func problem(for runtime: String) -> String? {
        guard !plans.isEmpty else { return nil }
        guard let plan = plan(for: runtime) else {
            if let pinned = plans.first(where: { $0.version != nil && $0.runtimes.first?.split(separator: ":").first == runtime.split(separator: ":").first }),
               let source = pinned.source, let version = pinned.version, let image = pinned.runtimes.first {
                return "\(source) requires version \(version). Choose \(CodingSettings.toolName(image)) or turn off automatic installation."
            }
            return "Choose a runtime for the detected project or turn off automatic installation."
        }
        return plan.warning
    }

    public static func request(_ server: ServerConfig, repo: String) async throws -> Self {
        let body = try JSONEncoder().encode(["repo": repo])
        let data = try await Membership.send(server.url, "/api/ai/environments/detect", method: "POST", body: body,
                                             token: server.token, session: .shared)
        return try JSONDecoder().decode(Self.self, from: data)
    }
}

public struct CodingSettings: Decodable, Sendable {
    public var environments: [CodingEnvironment] = []
    public var repositories: [String] = []
    public var runner = false
    public var multipleRuntimes: Bool?
    public var codexCLI: Bool?
    public var codexModels: [String]?

    public func agents(including saved: String = "") -> [String] {
        var result = ["auto", "codex", "claude"]
        if codexCLI == true || saved == "codex_cli" { result.append("codex_cli") }
        return result
    }

    public func models(for agent: String, fallback: [String: String] = [:]) -> [String: String] {
        let enabled = models ?? fallback
        if agent != "codex_cli" { return enabled }
        let supported = Set(codexModels ?? [])
        return enabled.filter { supported.contains($0.key) }
    }

    enum CodingKeys: String, CodingKey {
        case environments, repositories, runner, models, runtimes, services, sizes
        case multipleRuntimes = "multiple_runtimes"
        case codexCLI = "codex_cli"
        case codexModels = "codex_models"
    }

    public static func toolName(_ image: String) -> String {
        let names = ["node": "Node.js", "python": "Python", "golang": "Go", "ruby": "Ruby", "rust": "Rust",
                     "oven/bun": "Bun", "denoland/deno": "Deno", "php": "PHP", "eclipse-temurin": "Java",
                     "mcr.microsoft.com/dotnet/sdk": ".NET", "redis": "Redis", "postgres": "PostgreSQL",
                     "mongo": "MongoDB", "clickhouse/clickhouse-server": "ClickHouse"]
        let parts = image.split(separator: ":", maxSplits: 1)
        guard parts.count == 2, let name = names[String(parts[0])] else { return image }
        let version = parts[1].prefix { $0.isNumber || $0 == "." }
        return version.isEmpty ? name : "\(name) \(version)"
    }
    public var models: [String: String]?
    public var runtimes: [String] = []
    public var services: [String] = []
    public var sizes: [String] = []
    public var available: [String] {
        let taken = Set(environments.filter { !$0.archived }.map(\.repo))
        return repositories.filter { !taken.contains($0) }
    }
    public init() {}

    public enum Action: Sendable {
        case load, save(CodingEnvironment), refresh(CodingEnvironment), archive(CodingEnvironment)
        case owners(CodingEnvironment, Set<String>)
    }

    static func ownershipRequest(_ row: CodingEnvironment, _ owners: Set<String>) -> Data {
        AIGatewayAPI.json(["revision": row.revision, "expected": (row.owners ?? []).sorted(), "owners": owners.sorted()])
    }

    public static func request(_ server: ServerConfig, _ action: Action) async throws -> Self {
        var path = "/api/ai/environments"
        var body: Data?
        switch action {
        case .load: break
        case .save(let draft): body = try JSONEncoder().encode(draft)
        case .owners(let row, let owners):
            path += "/\(row.id)/owners"
            body = ownershipRequest(row, owners)
        case .refresh(let row), .archive(let row):
            path += "/\(row.id)/"
            if case .refresh = action { path += "refresh" } else { path += "archive" }
            body = try JSONEncoder().encode(["revision": row.revision])
        }
        let data = try await Membership.send(server.url, path, method: body == nil ? "GET" : "POST", body: body, token: server.token, session: .shared)
        return try JSONDecoder().decode(Self.self, from: data)
    }
}

public struct CodingAccess: Decodable, Sendable {
    public struct Team: Decodable, Sendable, Identifiable {
        public let id, key, name: String
    }
    public enum Mode: String, Codable, Sendable, CaseIterable {
        case disabled, enabled, teams
        public var label: String {
            switch self {
            case .disabled: "Disabled"
            case .enabled: "Enabled"
            case .teams: "Enabled for teams…"
            }
        }
    }
    public struct Organization: Decodable, Sendable, Identifiable {
        public let id: String
        public let connected: Bool
        public var mode: Mode
        public var teams: Set<String>
        public var name: String { id.hasPrefix("github.com/") ? String(id.dropFirst(11)) : id }
        public var canSave: Bool {
            mode == .disabled || (connected && (mode != .teams || !teams.isEmpty))
        }
        public func requestBody(revision: Int) -> Data {
            AIGatewayAPI.json(["revision": revision, "organization": id, "mode": mode.rawValue,
                               "teams": mode == .teams ? teams.sorted() : []])
        }
    }

    public let revision: Int
    public let organizations: [Organization]
    public let teams: [Team]
    public let login: String?

    public static func request(_ server: ServerConfig, edit: Data? = nil) async throws -> Self {
        let data = try await Membership.send(server.url, "/api/ai/coding", method: edit == nil ? "GET" : "PUT",
                                             body: edit, token: server.token, session: .shared)
        return try JSONDecoder().decode(Self.self, from: data)
    }

    public enum TaskMode: String, CaseIterable, Sendable {
        case implement, plan, investigate

        public var title: String {
            switch self {
            case .implement: "Implement"
            case .plan: "Plan"
            case .investigate: "Investigate"
            }
        }
    }

    static func draftRequest(issue: String, repository: String, instructions: String, verifyBrowser: Bool = false,
                             mode: TaskMode = .implement) -> Data {
        var body: [String: Any] = [
            "issue": issue, "repository": repository.trimmingCharacters(in: .whitespacesAndNewlines),
            "instructions": instructions.trimmingCharacters(in: .whitespacesAndNewlines),
            "draft_pull_request": mode == .implement
        ]
        if mode != .implement { body["mode"] = mode.rawValue }
        if mode == .implement && verifyBrowser { body["verify_browser"] = true }
        return AIGatewayAPI.json(body)
    }

    public static func start(_ server: ServerConfig, issue: String, repository: String, instructions: String, verifyBrowser: Bool = false, mode: TaskMode = .implement) async throws -> String {
        struct Started: Decodable { let session: String }
        let data = try await Membership.send(server.url, "/api/ai/coding/sessions", method: "POST",
                                             body: draftRequest(issue: issue, repository: repository, instructions: instructions, verifyBrowser: verifyBrowser, mode: mode),
                                             token: server.token, session: .shared)
        return try JSONDecoder().decode(Started.self, from: data).session
    }

    public static func restart(_ server: ServerConfig, session: String) async throws -> String {
        struct Started: Decodable { let session: String }
        let data = try await Membership.send(server.url, "/api/ai/coding/restart", method: "POST",
                                             body: AIGatewayAPI.json(["session": session, "draft_pull_request": true]),
                                             token: server.token, session: .shared)
        return try JSONDecoder().decode(Started.self, from: data).session
    }

    public struct Check: Decodable, Sendable {
        public let issue, repository: String
        public let allowed: Bool
    }

    public static func check(_ server: ServerConfig, issue: String, repository: String) async throws -> Check {
        let data = try await Membership.send(server.url, "/api/ai/coding/access", method: "POST",
                                             body: AIGatewayAPI.json(["issue": issue, "repository": repository]),
                                             token: server.token, session: .shared)
        return try JSONDecoder().decode(Check.self, from: data)
    }
}
