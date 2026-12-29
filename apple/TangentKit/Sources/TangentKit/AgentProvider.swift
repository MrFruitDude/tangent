import Foundation

/// Where an agent gets its model: a coding agent, a model service or a model's maker. The list, the logos
/// (`provider.<id>` in Icons.xcassets, from tools/agent-logos.py) and the naming rules follow T3 Code.
public struct AgentProvider: Hashable, Sendable, Identifiable {
    public let id: String
    public let title: String
    /// What it is called, in lower case and without words such as "code" and "cli".
    var names: [String]
    /// Words that name its models.
    var models: [String] = []
    /// The family its logo already says, so "Claude Opus 5.6" reads "Opus 5.6".
    var family: [String] = []
    /// Passes on other makers' models, so its logo says more than the model's.
    var routes = false

    /// A provider we have no logo for.
    public static func unknown(_ title: String) -> AgentProvider { AgentProvider(id: "", title: title, names: []) }
    public var hasLogo: Bool { !id.isEmpty }

    public static let all: [AgentProvider] = [
        // T3 Code's own providers.
        .init(id: "claude", title: "Claude", names: ["claude", "claudeagent"], models: ["claude", "opus", "sonnet", "haiku", "fable"], family: ["Claude "]),
        .init(id: "codex", title: "Codex", names: ["codex", "chatgpt", "openai"], models: ["gpt", "codex", "openai"], family: ["GPT-", "GPT "]),
        .init(id: "cursor", title: "Cursor", names: ["cursor", "grok build"], family: ["Grok "]),
        .init(id: "opencode", title: "OpenCode", names: ["opencode", "open code"]),
        .init(id: "copilot", title: "GitHub Copilot", names: ["copilot", "github copilot", "githubcopilot"]),
        .init(id: "antigravity", title: "Antigravity", names: ["antigravity", "google antigravity"], family: ["Gemini "]),
        .init(id: "fx", title: "fx", names: ["fx"]),
        .init(id: "kiro", title: "Kiro", names: ["kiro"]),
        .init(id: "muse", title: "Muse Code", names: ["muse", "meta"], models: ["muse", "llama", "meta"], family: ["Muse "]),
        .init(id: "pi", title: "Pi", names: ["pi"]),
        .init(id: "acp", title: "ACP agent", names: ["acp registry", "acpregistry"]),
        // Services.
        .init(id: "openrouter", title: "OpenRouter", names: ["openrouter", "open router"], routes: true),
        .init(id: "ollama", title: "Ollama", names: ["ollama"], routes: true),
        .init(id: "anthropic", title: "Anthropic", names: ["anthropic"]),
        // Agents of the ACP registry.
        .init(id: "amp-acp", title: "Amp", names: ["amp"]),
        .init(id: "auggie", title: "Auggie", names: ["auggie", "augment"]),
        .init(id: "autohand", title: "Autohand Code", names: ["autohand"]),
        .init(id: "bob", title: "Bob", names: ["bob", "ibm bob"]),
        .init(id: "cline", title: "Cline", names: ["cline"]),
        .init(id: "codebuddy-code", title: "Codebuddy Code", names: ["codebuddy"]),
        .init(id: "cortex-code", title: "Cortex Code", names: ["cortex", "snowflake cortex"]),
        .init(id: "corust-agent", title: "Corust Agent", names: ["corust"]),
        .init(id: "crow-cli", title: "Crow", names: ["crow"]),
        .init(id: "deepagents", title: "DeepAgents", names: ["deepagents", "deep agents"]),
        .init(id: "devin", title: "Devin", names: ["devin"]),
        .init(id: "dimcode", title: "DimCode", names: ["dimcode", "dim"]),
        .init(id: "dirac", title: "Dirac", names: ["dirac"]),
        .init(id: "factory-droid", title: "Factory Droid", names: ["factory", "droid"]),
        .init(id: "fast-agent", title: "fast-agent", names: ["fast agent"]),
        .init(id: "gemini", title: "Gemini", names: ["gemini", "google"], models: ["gemini", "gemma"], family: ["Gemini "]),
        .init(id: "gitlab-duo", title: "GitLab Duo", names: ["gitlab duo", "gitlab"]),
        .init(id: "glm-acp-agent", title: "GLM", names: ["glm", "zai", "z ai", "zhipu"], models: ["glm"]),
        .init(id: "goose", title: "goose", names: ["goose"]),
        .init(id: "harn", title: "Harn", names: ["harn"]),
        .init(id: "junie", title: "Junie", names: ["junie", "jetbrains junie"]),
        .init(id: "kilo", title: "Kilo", names: ["kilo"]),
        .init(id: "kimchi", title: "Kimchi", names: ["kimchi"]),
        .init(id: "kimi-code", title: "Kimi", names: ["kimi", "moonshot"], models: ["kimi", "moonshot"]),
        .init(id: "minimax-code", title: "MiniMax", names: ["minimax"], models: ["minimax"]),
        .init(id: "minion-code", title: "Minion Code", names: ["minion"]),
        .init(id: "mistral-vibe", title: "Mistral Vibe", names: ["mistral vibe", "vibe"]),
        .init(id: "nova", title: "Nova", names: ["nova"]),
        .init(id: "poolside", title: "Poolside", names: ["poolside"]),
        .init(id: "qoder", title: "Qoder", names: ["qoder"]),
        .init(id: "qwen-code", title: "Qwen", names: ["qwen", "alibaba"], models: ["qwen", "qwq"]),
        .init(id: "sigit", title: "siGit Code", names: ["sigit"]),
        .init(id: "stakpak", title: "Stakpak", names: ["stakpak"]),
        .init(id: "vtcode", title: "VT Code", names: ["vtcode", "vt"]),
        // Makers of models that others run.
        .init(id: "grok", title: "xAI", names: ["grok", "xai", "x ai"], models: ["grok"], family: ["Grok "]),
        .init(id: "deepseek", title: "DeepSeek", names: ["deepseek"], models: ["deepseek"]),
        .init(id: "mistral", title: "Mistral", names: ["mistral"], models: ["mistral", "codestral", "devstral", "magistral"]),
    ]

    private static func words(_ text: String) -> [String] {
        text.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
    }

    private static let fillers: Set<String> = ["code", "cli", "agent", "app", "desktop", "ide", "t3", "the"]

    /// The provider a program or service is called after: "Claude Code", "Codex CLI 0.9", "githubCopilot".
    /// The name must come first, so "Nova" is one and "Project Nova" isn't. The longest name wins.
    public static func named(_ text: String?) -> AgentProvider? {
        let said = words(text ?? "")
        func match(_ said: [String]) -> AgentProvider? {
            var best: (provider: AgentProvider, length: Int)?
            for provider in all {
                for name in provider.names {
                    let parts = name.split(separator: " ").map(String.init)
                    if said.starts(with: parts), parts.count > best?.length ?? 0 { best = (provider, parts.count) }
                }
            }
            return best?.provider
        }
        // "fast-agent" is a name of its own; "T3 Code (Codex)" is Codex.
        return match(said) ?? match(said.filter { !fillers.contains($0) })
    }

    /// The maker of a model: "gpt-6-codex", "Qwen3 Coder".
    public static func making(_ model: String?) -> AgentProvider? {
        // "gpt" and "gpt6", not every word that begins with "meta".
        func says(_ word: String, _ name: String) -> Bool { word.hasPrefix(name) && word.dropFirst(name.count).allSatisfy(\.isNumber) }
        return words(model ?? "").lazy.compactMap { w in all.first { $0.models.contains { says(w, $0) } } }.first
    }

    // MARK: Short model names, as T3 Code writes them

    private static let families = ["Claude ", "GPT-", "GPT ", "Gemini ", "Muse ", "Grok "]
    /// Words for a variant: "4 Pro" doesn't say of what, unless the logo beside it does.
    private static let variants: Set<String> = [
        "pro", "flash", "mini", "max", "lite", "nano", "ultra", "plus", "fast", "turbo", "preview", "latest", "thinking", "reasoning", "build",
        "code", "image", "vision", "audio", "live", "custom", "tools", "exp", "experimental", "chat", "tts", "stt", "non", "transcribe",
    ]

    /// "Opus 5.6" for "Claude Opus 5.6", but "Gemini 4 Pro" in full beside another provider's logo.
    public static func shortName(_ model: String, beside provider: AgentProvider?) -> String {
        func named(_ text: String) -> [String] {
            text.replacingOccurrences(of: #"\(.*?\)"#, with: " ", options: .regularExpression)
                .split { $0.isWhitespace || $0 == "-" }.map(String.init)
                .filter { $0.range(of: #"^[vV]?\d+(\.\d+)*[A-Za-z]?$"#, options: .regularExpression) == nil }
        }
        func namesModel(_ text: String) -> Bool { named(text).contains { !variants.contains($0.lowercased()) } }
        // "Anthropic: Claude Opus 5.6", as routers list it.
        let plain = model.replacingOccurrences(of: #"^[A-Z][\w.&\- ]{0,24}: (?=\S)"#, with: "", options: .regularExpression)
        if let prefix = families.first(where: { plain.hasPrefix($0) }) {
            let rest = plain.dropFirst(prefix.count).trimmingCharacters(in: .whitespaces)
            if provider?.family.contains(prefix) == true ? !named(rest).isEmpty : namesModel(rest) {
                return rest.contains(where: \.isWhitespace) ? rest : rest.replacingOccurrences(of: "-", with: " ")
            }
        }
        return namesModel(plain) ? plain : model
    }
}

extension AgentIdentity {
    /// Whose logo stands beside its model. Like T3 Code, that is the program it runs in: Opus in Cursor has
    /// Cursor's. Without one it is the service it named, then the model's maker.
    public var runsOn: AgentProvider? {
        if let known = AgentProvider.named(harness) { return known }
        let service = AgentProvider.named(provider)
        if let service, service.routes { return service }
        return AgentProvider.making(model) ?? service ?? (harness ?? provider).map(AgentProvider.unknown)
    }

    public var modelTitle: String? { model.map { AgentProvider.shortName($0, beside: runsOn) } }

    /// "High" for "high".
    public var effortTitle: String? {
        guard let effort, let first = effort.first else { return nil }
        return effort.lowercased() == "xhigh" ? "Extra High" : first.uppercased() + effort.dropFirst()
    }
}
