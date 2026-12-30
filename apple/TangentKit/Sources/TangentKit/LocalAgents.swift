import Foundation

// The Tangent agent on your own subscription: which coding agents Tangent can run on this Mac,
// how it finds them, and what the person chose. Protocols are in LocalAgentProtocol.swift, the
// chat they fill in LocalAgentChat.swift, and process launching is Mac only (macOS/LocalAgentRuntime.swift).
//
// The design follows T3 Code (packages/provider-acp-registry, packages/shared/src/shell.ts and
// apps/server/src/provider). MIT License, Copyright (c) 2026 T3 Tools Inc. The notice is in
// apple/Shared/Resources/LICENSE-t3code.txt.
//
// Tangent never reads, copies or stores an agent's sign-in. Each program signs itself in.

/// How a program is spoken to.
public enum LocalAgentWire: String, Sendable { case claude, codex, acp }

/// A coding agent Tangent can run on this Mac.
public struct LocalAgentKind: Identifiable, Hashable, Sendable {
    /// Also its logo (`provider.<id>`).
    public let id: String
    public let title: String
    /// The program, as people know it.
    public let program: String
    /// What pays for it.
    public let plan: String
    public let wire: LocalAgentWire
    /// The command's names, first choice first.
    public let commands: [String]
    /// What makes it speak its protocol.
    public var arguments: [String] = []
    public var environment: [String: String] = [:]
    /// The one command that installs or updates it, and the one that signs it in.
    public let install: String
    public let signIn: String
    /// Tangent can take every tool but its own away from it. The others keep their own tools, and
    /// Tangent only refuses what they ask permission for.
    public var confined = false

    public static let all: [LocalAgentKind] = [
        .init(id: "claude", title: "Claude", program: "Claude Code", plan: "Your Claude plan, through Claude Code", wire: .claude, commands: ["claude"],
              install: "curl -fsSL https://claude.ai/install.sh | bash", signIn: "claude auth login", confined: true),
        .init(id: "codex", title: "ChatGPT", program: "Codex", plan: "Your ChatGPT plan, through Codex", wire: .codex, commands: ["codex"], arguments: ["app-server"],
              install: "npm install -g @openai/codex@latest", signIn: "codex login", confined: true),
        // Agents of the ACP registry (agentclientprotocol.com), started from the program that is installed.
        .init(id: "opencode", title: "OpenCode", program: "OpenCode", plan: "The accounts you set up in OpenCode", wire: .acp, commands: ["opencode"], arguments: ["acp"],
              environment: ["OPENCODE_CONFIG_CONTENT": #"{"permission":{"*":"deny","tangent_*":"allow"}}"#],
              install: "curl -fsSL https://opencode.ai/install | bash", signIn: "opencode auth login"),
        .init(id: "copilot", title: "GitHub Copilot", program: "Copilot CLI", plan: "Your Copilot plan", wire: .acp, commands: ["copilot"], arguments: ["--acp"],
              install: "npm install -g @github/copilot@latest", signIn: "copilot login"),
        .init(id: "cursor", title: "Cursor", program: "Cursor CLI", plan: "Your Cursor plan", wire: .acp, commands: ["cursor-agent"], arguments: ["acp"],
              install: "curl https://cursor.com/install -fsS | bash", signIn: "cursor-agent login"),
        .init(id: "gemini", title: "Gemini", program: "Gemini CLI", plan: "Your Google account", wire: .acp, commands: ["gemini"], arguments: ["--acp"],
              install: "npm install -g @google/gemini-cli@latest", signIn: "gemini"),
        .init(id: "grok", title: "Grok", program: "Grok Build", plan: "Your xAI account", wire: .acp, commands: ["grok"], arguments: ["agent", "stdio"],
              install: "npm install -g @xai-official/grok@latest", signIn: "grok login"),
        .init(id: "kimi-code", title: "Kimi", program: "Kimi Code", plan: "Your Kimi membership", wire: .acp, commands: ["kimi"], arguments: ["acp"],
              install: "npm install -g @moonshot-ai/kimi-code@latest", signIn: "kimi login"),
        .init(id: "mistral-vibe", title: "Mistral Vibe", program: "Mistral Vibe", plan: "Your Mistral account", wire: .acp, commands: ["vibe-acp"],
              install: "uv tool install --upgrade mistral-vibe", signIn: "vibe --setup"),
        .init(id: "qwen-code", title: "Qwen", program: "Qwen Code", plan: "Your Qwen account", wire: .acp, commands: ["qwen"], arguments: ["--acp"],
              install: "npm install -g @qwen-code/qwen-code@latest", signIn: "qwen"),
        .init(id: "factory-droid", title: "Factory Droid", program: "Droid", plan: "Your Factory account", wire: .acp, commands: ["droid"], arguments: ["exec", "--output-format", "acp-daemon"],
              environment: ["DROID_DISABLE_AUTO_UPDATE": "true"], install: "npm install -g droid@latest", signIn: "droid"),
        .init(id: "auggie", title: "Auggie", program: "Auggie CLI", plan: "Your Augment account", wire: .acp, commands: ["auggie"], arguments: ["--acp"],
              environment: ["AUGMENT_DISABLE_AUTO_UPDATE": "1"], install: "npm install -g @augmentcode/auggie@latest", signIn: "auggie login"),
        .init(id: "kilo", title: "Kilo", program: "Kilo CLI", plan: "Your Kilo account", wire: .acp, commands: ["kilo"], arguments: ["acp"],
              install: "npm install -g @kilocode/cli@latest", signIn: "kilo auth login"),
        .init(id: "cline", title: "Cline", program: "Cline CLI", plan: "The accounts you set up in Cline", wire: .acp, commands: ["cline"], arguments: ["--acp"],
              install: "npm install -g cline@latest", signIn: "cline auth"),
        .init(id: "goose", title: "goose", program: "goose", plan: "The provider you set up in goose", wire: .acp, commands: ["goose"], arguments: ["acp"],
              install: "brew install block-goose-cli", signIn: "goose configure"),
    ]

    public static func named(_ id: String?) -> LocalAgentKind? { all.first { $0.id == id } }
}

/// A model an agent offers, with its reasoning levels (lowest first; empty when it has none).
public struct LocalAgentModel: Codable, Hashable, Sendable, Identifiable {
    public var id: String
    public var title: String
    public var efforts: [String]
    public var defaultEffort: String?
    public var isDefault: Bool

    public init(id: String, title: String, efforts: [String] = [], defaultEffort: String? = nil, isDefault: Bool = false) {
        self.id = id; self.title = title; self.efforts = efforts; self.defaultEffort = defaultEffort; self.isDefault = isDefault
    }
}

/// What a look at the program found.
public struct LocalAgentStatus: Codable, Hashable, Sendable {
    public enum State: Codable, Hashable, Sendable {
        case unknown, missing, signedOut, ready
        /// It is installed but didn't answer as expected, usually because it is old.
        case broken(String)
    }
    public var state: State
    /// "Pro", "Max", "Gateway"… nil when it doesn't say.
    public var plan: String?
    public var models: [LocalAgentModel]

    public init(_ state: State = .unknown, plan: String? = nil, models: [LocalAgentModel] = []) {
        self.state = state; self.plan = plan; self.models = models
    }
    public var isReady: Bool { state == .ready }
}

/// A model and its reasoning level. Nil: what the agent uses by itself.
public struct LocalAgentChoice: Codable, Hashable, Sendable {
    public var model: String?
    public var effort: String?
    public init(model: String? = nil, effort: String? = nil) { self.model = model; self.effort = effort }
}

/// What the person set up on this Mac (UserDefaults, no secrets).
public struct LocalAgentPrefs: Codable, Hashable, Sendable {
    public static let defaultsKey = "agent.local"
    /// Connected agents, in the order they were added.
    public var connected: [String] = []
    public var off: Set<String> = []
    public var preferred: String?
    public var choices: [String: LocalAgentChoice] = [:]
    /// What each one last answered, so lists draw at once.
    public var seen: [String: LocalAgentStatus] = [:]

    public init() {}

    public static func load(_ defaults: UserDefaults = .standard) -> LocalAgentPrefs {
        defaults.data(forKey: defaultsKey).flatMap { try? JSONDecoder().decode(LocalAgentPrefs.self, from: $0) } ?? LocalAgentPrefs()
    }

    public func save(_ defaults: UserDefaults = .standard) {
        if let data = try? JSONEncoder().encode(self) { defaults.set(data, forKey: Self.defaultsKey) }
    }

    /// Connected and switched on.
    public var active: [LocalAgentKind] { connected.filter { !off.contains($0) }.compactMap { LocalAgentKind.named($0) } }

    /// The one new chats use: the chosen default while it is on, else the first that is.
    public var defaultKind: LocalAgentKind? { active.first { $0.id == preferred } ?? active.first }

    public mutating func connect(_ id: String) {
        if !connected.contains(id) { connected.append(id) }
        off.remove(id)
        if preferred == nil { preferred = id }
    }

    public mutating func disconnect(_ id: String) {
        connected.removeAll { $0 == id }
        off.remove(id)
        choices[id] = nil
        seen[id] = nil
        if preferred == id { preferred = active.first?.id }
    }

    public mutating func setOn(_ id: String, _ on: Bool) {
        if on { off.remove(id) } else { off.insert(id) }
    }

    /// The model and level a chat with `id` starts with: the choice while the agent still offers
    /// it, else its default. Medium is enough for questions about issues, so it is the first level.
    public func resolved(_ id: String) -> LocalAgentChoice {
        let models = seen[id]?.models ?? []
        let saved = choices[id] ?? LocalAgentChoice()
        guard let model = models.first(where: { $0.id == saved.model }) ?? models.first(where: \.isDefault) ?? models.first else { return saved }
        let effort = saved.effort.flatMap { model.efforts.contains($0) ? $0 : nil }
            ?? (model.efforts.contains("medium") ? "medium" : model.defaultEffort ?? model.efforts.first)
        return LocalAgentChoice(model: model.id, effort: effort)
    }
}

/// Words for the settings page and the picker.
public enum LocalAgentText {
    static let gateway = "Gateway", apiKey = "API key"

    public static func effort(_ level: String) -> String {
        switch level.lowercased() {
        case "xhigh", "x-high": "Extra high"
        case "none": "Off"
        default: level.prefix(1).uppercased() + level.dropFirst().replacingOccurrences(of: "_", with: " ")
        }
    }

    /// The line under a connected agent's name.
    public static func detail(_ kind: LocalAgentKind, _ status: LocalAgentStatus) -> String {
        switch status.state {
        case .unknown: "Checking…"
        case .missing: "\(kind.program) isn't installed on this Mac"
        case .signedOut: "\(kind.program) is signed out"
        case .broken(let why): why
        // Signed in by other means than the plan, so it doesn't claim the plan pays.
        case .ready where status.plan == gateway: "\(kind.program), signed in through a gateway"
        case .ready where status.plan == apiKey: "\(kind.program), signed in with an API key"
        case .ready: status.plan.map { "\(kind.plan) (\($0))" } ?? kind.plan
        }
    }

    /// The one command that gets it working, if one does.
    public static func fix(_ kind: LocalAgentKind, _ status: LocalAgentStatus) -> (note: String, command: String)? {
        switch status.state {
        case .missing: ("Install \(kind.program) in Terminal, then check again.", kind.install)
        case .signedOut: ("Sign in from Terminal, then check again.", kind.signIn)
        case .broken: ("Update \(kind.program) in Terminal, then check again.", kind.install)
        case .unknown, .ready: nil
        }
    }

    /// Said before connecting an agent whose own tools Tangent can't take away.
    public static func ownTools(_ kind: LocalAgentKind) -> String? {
        kind.confined ? nil : "\(kind.program) keeps its own tools on this Mac, such as reading files or running commands. Tangent says no whenever it asks to use them, but some agents don't ask."
    }

    /// "GPT-6.2-Sol" reads "GPT-6.2 Sol".
    static func model(_ name: String) -> String {
        guard name.hasPrefix("GPT-") else { return name }
        let parts = name.split(separator: "-", omittingEmptySubsequences: true)
        return parts.count > 2 ? "\(parts[0])-\(parts[1]) \(parts[2...].joined(separator: " "))" : name
    }

    static func plan(_ raw: String?) -> String? {
        guard var p = raw?.trimmingCharacters(in: .whitespaces), !p.isEmpty, p.lowercased() != "unknown" else { return nil }
        for prefix in ["Claude ", "claude_", "ChatGPT "] where p.hasPrefix(prefix) { p = String(p.dropFirst(prefix.count)) }
        p = p.replacingOccurrences(of: "_", with: " ")
        return p.prefix(1).uppercased() + p.dropFirst()
    }
}

// MARK: - Finding programs

/// An app opened from the Dock gets the system's bare PATH, so Tangent asks the login shell for
/// the real one, as T3 Code does (packages/shared/src/shell.ts), and falls back to where installers put things.
public enum LocalAgentEnvironment {
    /// Read from the login shell: where programs are, and where an agent keeps its own settings.
    /// API keys are left out on purpose, or the agent would bill them in place of the subscription.
    public static let captured = ["PATH", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
                                  "HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY", "NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE"]
    /// Passed on from Tangent's own environment.
    static let kept = captured + ["HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "__CF_USER_TEXT_ENCODING"]

    static func start(_ name: String) -> String { "__TANGENT_ENV_\(name)_START__" }
    static func end(_ name: String) -> String { "__TANGENT_ENV_\(name)_END__" }

    /// The shells to ask, in order.
    public static func shells(_ environment: [String: String], user: String?) -> [String] {
        var out: [String] = []
        for s in [environment["SHELL"], user, "/bin/zsh"] {
            if let s = s?.trimmingCharacters(in: .whitespaces), s.hasPrefix("/"), !out.contains(s) { out.append(s) }
        }
        return out
    }

    /// Arguments that make a login shell print the captured names between markers. A profile may
    /// print anything around them.
    public static func captureArguments() -> [String] {
        let body = captured.map { "printf '%s\\n' '\(start($0))'; /usr/bin/printenv \($0) || true; printf '%s\\n' '\(end($0))'" }.joined(separator: "; ")
        return ["-ilc", body]
    }

    public static func parse(_ output: String) -> [String: String] {
        var out: [String: String] = [:]
        for name in captured {
            guard let from = output.range(of: start(name)), let to = output.range(of: end(name), range: from.upperBound..<output.endIndex) else { continue }
            let value = output[from.upperBound..<to.lowerBound].trimmingCharacters(in: .whitespacesAndNewlines)
            if !value.isEmpty { out[name] = value }
        }
        return out
    }

    /// Where installers put programs when no shell answers.
    static func usualPlaces(home: String) -> [String] {
        ["\(home)/.local/bin", "/opt/homebrew/bin", "/usr/local/bin", "\(home)/.claude/local", "\(home)/.opencode/bin", "\(home)/.bun/bin", "\(home)/.npm-global/bin", "\(home)/.cargo/bin"]
    }

    /// PATH: the shell's, then Tangent's own, then the usual places, each once.
    public static func path(shell: String?, inherited: String?, home: String) -> String {
        var out: [String] = []
        for dir in [shell, inherited].compactMap({ $0 }).flatMap({ $0.split(separator: ":").map(String.init) }) + usualPlaces(home: home) where dir.hasPrefix("/") && !out.contains(dir) {
            out.append(dir)
        }
        return out.joined(separator: ":")
    }

    /// The environment an agent starts with. A short list of names, so nothing meant for another
    /// program (an API key, a parent agent's session) reaches it.
    public static func make(inherited: [String: String], shell: [String: String], home: String) -> [String: String] {
        var out = inherited.filter { kept.contains($0.key) }
        out.merge(shell) { $1 }
        out["HOME"] = home
        out["PATH"] = path(shell: shell["PATH"], inherited: inherited["PATH"], home: home)
        return out
    }

    /// The first of `commands` on `path`.
    public static func find(_ commands: [String], path: String, isExecutable: (String) -> Bool) -> String? {
        let dirs = path.split(separator: ":")
        for command in commands {
            for dir in dirs where isExecutable("\(dir)/\(command)") { return "\(dir)/\(command)" }
        }
        return nil
    }
}

// MARK: - The way into Tangent

/// A short-lived way for the agent to reach Tangent's tools (server: `agent/local.rs`).
public struct LocalAgentAccess: Decodable, Sendable, Hashable {
    public var token: String
    /// The identity its writes are signed with.
    public var agent: String
    public var name: String
    public var expiresAt: String

    /// Whether it should be renewed before another question.
    public func isEnding(now: Date) -> Bool {
        AgentRules.parseDate(expiresAt).map { $0.timeIntervalSince(now) < 30 * 60 } ?? true
    }
}

extension AgentAPI {
    /// Said when the server is older than the app.
    public static let localNeedsUpdate = "Your Tangent server needs an update before it can work with your own agents."

    public static func startLocal(_ c: ServerConfig, kind: LocalAgentKind, model: String?, effort: String?, machine: String?, session: URLSession = .shared) async throws -> LocalAgentAccess {
        var body: [String: Any] = ["provider": kind.id == "codex" ? "Codex" : kind.title, "harness": kind.program]
        if let model { body["model"] = model }
        if let effort { body["effort"] = effort }
        if let machine { body["machine"] = machine }
        do {
            let data = try await Membership.send(c.url, "/api/agent/local-session", method: "POST", body: json(body), token: c.token, session: session)
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            return try decoder.decode(LocalAgentAccess.self, from: data)
        } catch let e as Membership.Failure where e.status == 404 || e.status == 405 {
            throw Membership.Failure(status: e.status, message: localNeedsUpdate)
        }
    }

    public static func endLocal(_ c: ServerConfig, token: String, session: URLSession = .shared) async {
        _ = try? await Membership.send(c.url, "/api/agent/local-session", method: "DELETE", body: nil, token: token, session: session)
    }
}
