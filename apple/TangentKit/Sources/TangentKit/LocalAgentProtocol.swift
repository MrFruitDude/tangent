import Foundation

// Speaking to a coding agent over its standard input and output: Claude Code's stream-json, Codex's
// app-server and the Agent Client Protocol (ACP). Each driver is a plain state machine. It takes the
// lines a program prints and says what to write back and what happened, so it runs against recorded
// output in tests and never starts a process itself.
//
// Ported in design from T3 Code (packages/effect-acp and apps/server/src/orchestration-v2/Adapters,
// ClaudeAdapter.ts and CodexAdapter.ts). MIT License, Copyright (c) 2026 T3 Tools Inc. The notice is
// in apple/Shared/Resources/LICENSE-t3code.txt.

/// How a turn ended.
public enum LocalAgentEnd: Equatable, Sendable {
    case done, stopped, signedOut
    case failed(String)
}

public enum LocalAgentEvent: Equatable, Sendable {
    /// The program's own id for this chat, to continue it later.
    case session(String)
    case status(LocalAgentStatus)
    /// More of the answer. A new `block` starts a new paragraph of its own.
    case text(String, block: String)
    case thinking(String, block: String)
    /// A tool call started, changed or ended (by id).
    case tool(id: String, name: String, detail: String?, state: ToolState)
    case finished(LocalAgentEnd)

    public enum ToolState: String, Codable, Sendable { case running, done, failed }
}

public enum LocalAgentAction: Equatable, Sendable {
    /// One line for the program's standard input.
    case write(String)
    case event(LocalAgentEvent)
}

/// What goes to the agent in one turn.
public struct LocalAgentPrompt: Equatable, Sendable {
    public struct Image: Equatable, Sendable {
        public var path: String
        public var mime: String
        public var base64: String
        public init(path: String, mime: String, base64: String) { self.path = path; self.mime = mime; self.base64 = base64 }
    }
    public var text: String
    public var images: [Image]
    public init(_ text: String, images: [Image] = []) { self.text = text; self.images = images }
}

/// What a chat starts with.
public struct LocalAgentSetup: Equatable, Sendable {
    /// Tangent's `/mcp`; nil when only looking at what the agent offers.
    public var server: URL?
    /// The name of the environment variable that holds the token. Its value never goes in an argument.
    public static let tokenVariable = "TANGENT_AGENT_TOKEN"
    public var system: String
    public var model: String?
    public var effort: String?
    /// The program's id of a chat to continue.
    public var resume: String?
    /// An empty private folder.
    public var directory: String
    /// For ACP, which takes the header itself, over standard input.
    public var token: String?

    public init(server: URL? = nil, system: String = "", model: String? = nil, effort: String? = nil, resume: String? = nil, directory: String, token: String? = nil) {
        self.server = server; self.system = system; self.model = model; self.effort = effort; self.resume = resume; self.directory = directory; self.token = token
    }
}

public protocol LocalAgentDriver: Sendable {
    /// The program started.
    mutating func open() -> [LocalAgentAction]
    mutating func send(_ prompt: LocalAgentPrompt) -> [LocalAgentAction]
    mutating func stop() -> [LocalAgentAction]
    mutating func receive(_ line: String) -> [LocalAgentAction]
}

public enum LocalAgentDrivers {
    public static func make(_ kind: LocalAgentKind, _ setup: LocalAgentSetup) -> any LocalAgentDriver {
        switch kind.wire {
        case .claude: ClaudeDriver(setup)
        case .codex: CodexDriver(setup)
        case .acp: ACPDriver(setup)
        }
    }

    /// The arguments the program starts with. They are visible to every program on the Mac, so
    /// nothing secret goes in them.
    public static func arguments(_ kind: LocalAgentKind, _ setup: LocalAgentSetup) -> [String] {
        kind.wire == .claude ? ClaudeDriver.arguments(setup) : kind.arguments
    }

    /// Added to the program's environment.
    public static func environment(_ kind: LocalAgentKind) -> [String: String] {
        // Keep the person's own instructions and notes for coding out of Tangent's chats.
        kind.wire == .claude ? ["CLAUDE_CODE_DISABLE_CLAUDE_MDS": "1", "CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1"] : kind.environment
    }
}

/// Splits what a program prints into lines, whatever pieces it arrives in.
public struct LineBuffer: Sendable {
    private var rest = Data()
    /// A line longer than this is dropped, so a broken program can't fill the memory.
    static let limit = 32 << 20
    public init() {}

    public mutating func add(_ data: Data) -> [String] {
        rest.append(data)
        var out: [String] = []
        while let end = rest.firstIndex(of: 0x0A) {
            let line = String(decoding: rest[rest.startIndex..<end], as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            rest = Data(rest[rest.index(after: end)...])
            if !line.isEmpty { out.append(line) }
        }
        if rest.count > Self.limit { rest = Data() }
        return out
    }
}

typealias JSONObject = [String: Any]

enum Wire {
    static func object(_ line: String) -> JSONObject? {
        (try? JSONSerialization.jsonObject(with: Data(line.utf8))) as? JSONObject
    }

    static func line(_ o: JSONObject) -> LocalAgentAction {
        let data = (try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys, .withoutEscapingSlashes])) ?? Data("{}".utf8)
        return .write(String(decoding: data, as: UTF8.self))
    }

    /// The tool as Tangent names it: "mcp__tangent__create_issue" and "tangent_create_issue" are "create_issue".
    static func tool(_ name: String) -> String {
        for prefix in ["mcp__tangent__", "tangent__", "tangent_", "tangent.", "tangent/"] where name.hasPrefix(prefix) { return String(name.dropFirst(prefix.count)) }
        return name
    }

    /// What a tool call is about, from its arguments: an issue, a title, a search.
    static func detail(_ input: Any?) -> String? {
        guard let input = input as? JSONObject else { return nil }
        for key in ["issue", "title", "query", "name", "project", "document", "team", "id"] {
            if let s = input[key] as? String, !s.isEmpty { return String(s.prefix(120)) }
        }
        return nil
    }

    /// Whether an error is about signing in.
    static func signedOut(_ text: String) -> Bool {
        let t = text.lowercased()
        return ["not logged in", "please run /login", "authentication_failed", "invalid api key", "oauth token has expired", "authentication required", "please sign in", "please log in", "not signed in", "refresh token", "401 unauthorized"].contains { t.contains($0) }
    }
}

// MARK: - Claude Code

/// `claude -p` with JSON lines both ways, as the Claude Agent SDK runs it.
struct ClaudeDriver: LocalAgentDriver {
    let setup: LocalAgentSetup
    private var stopping = false
    /// The message being streamed, and those that were: their text is not taken twice.
    private var message = ""
    private var streamed: Set<String> = []
    private var requests = 0
    private var signedOut = false

    init(_ setup: LocalAgentSetup) { self.setup = setup }

    /// No built-in tools, no other tool servers, no hooks, no skills. The person's settings are
    /// loaded because Claude Code's sign-in can come from them (a gateway, for one).
    static func arguments(_ s: LocalAgentSetup) -> [String] {
        var a = ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages",
                 "--tools", "", "--strict-mcp-config", "--setting-sources", "user", "--settings", #"{"disableAllHooks":true}"#, "--disable-slash-commands",
                 "--permission-mode", "dontAsk"]
        if let server = s.server {
            // The variable's name, not its value.
            let config: JSONObject = ["mcpServers": ["tangent": ["type": "http", "url": server.absoluteString, "alwaysLoad": true,
                                                                "headers": ["Authorization": "Bearer ${\(LocalAgentSetup.tokenVariable)}"]] as JSONObject]]
            let json = (try? JSONSerialization.data(withJSONObject: config, options: [.sortedKeys, .withoutEscapingSlashes])) ?? Data()
            a += ["--mcp-config", String(decoding: json, as: UTF8.self), "--allowedTools", "mcp__tangent"]
        } else {
            a += ["--no-session-persistence"]
        }
        if !s.system.isEmpty { a += ["--system-prompt", s.system] }
        if let m = s.model { a += ["--model", m] }
        if let e = s.effort { a += ["--effort", e] }
        if let r = s.resume { a += ["--resume", r] }
        return a
    }

    private mutating func control(_ request: JSONObject) -> LocalAgentAction {
        requests += 1
        return Wire.line(["type": "control_request", "request_id": "tangent-\(requests)", "request": request])
    }

    mutating func open() -> [LocalAgentAction] { [control(["subtype": "initialize"])] }

    mutating func send(_ prompt: LocalAgentPrompt) -> [LocalAgentAction] {
        stopping = false
        signedOut = false
        let images: [JSONObject] = prompt.images.map { ["type": "image", "source": ["type": "base64", "media_type": $0.mime, "data": $0.base64]] }
        let content = images + [["type": "text", "text": prompt.text]]
        return [Wire.line(["type": "user", "message": ["role": "user", "content": content] as JSONObject, "parent_tool_use_id": NSNull()])]
    }

    mutating func stop() -> [LocalAgentAction] {
        stopping = true
        return [control(["subtype": "interrupt"])]
    }

    mutating func receive(_ line: String) -> [LocalAgentAction] {
        guard let o = Wire.object(line) else { return [] }
        switch o["type"] as? String {
        case "control_response":
            guard let r = (o["response"] as? JSONObject)?["response"] as? JSONObject, r["models"] is [Any] else { return [] }
            return [.event(.status(Self.status(r)))]
        case "control_request":
            // Nothing should ask with these arguments. If something does, the answer is no.
            guard let id = o["request_id"] as? String else { return [] }
            let asks = (o["request"] as? JSONObject)?["subtype"] as? String
            let answer: JSONObject = asks == "can_use_tool"
                ? ["subtype": "success", "request_id": id, "response": ["behavior": "deny", "message": "Only Tangent's tools are available here."]]
                : ["subtype": "error", "request_id": id, "error": "Not available in Tangent"]
            return [Wire.line(["type": "control_response", "response": answer])]
        case "system":
            guard o["subtype"] as? String == "init", let id = o["session_id"] as? String else { return [] }
            return [.event(.session(id))]
        case "stream_event": return stream(o)
        case "assistant": return assistant(o)
        case "user": return results(o)
        case "result": return result(o)
        default: return []
        }
    }

    static func status(_ r: JSONObject) -> LocalAgentStatus {
        let raw = (r["models"] as? [JSONObject]) ?? []
        let standard = raw.first { $0["value"] as? String == "default" }?["resolvedModel"] as? String
        var known: Set<String> = []
        let models: [LocalAgentModel] = raw.compactMap { m in
            guard let id = m["value"] as? String, id != "default" else { return nil }
            var name = m["displayName"] as? String ?? id
            // A gateway lists everything it has, other makers' models too, and Claude's a second time.
            if m["description"] as? String == "From gateway" {
                guard name.hasPrefix("Claude ") else { return nil }
                name = String(name.dropFirst(7))
            }
            guard known.insert(m["resolvedModel"] as? String ?? id).inserted else { return nil }
            // "Opus 5.6 · For complex work" says the version, which the name leaves out.
            let long = (m["description"] as? String)?.components(separatedBy: " · ").first ?? name
            return LocalAgentModel(id: id, title: long.hasPrefix(name) && long.count <= 40 ? long : name, efforts: m["supportedEffortLevels"] as? [String] ?? [],
                                   isDefault: standard != nil && m["resolvedModel"] as? String == standard)
        }
        let account = r["account"] as? JSONObject ?? [:]
        let given = { (key: String) -> String? in (account[key] as? String).flatMap { $0.isEmpty || $0 == "none" ? nil : $0 } }
        let elsewhere = given("apiProvider").map { $0 != "firstParty" } ?? false
        let plan = LocalAgentText.plan(given("subscriptionType"))
        let source = given("tokenSource")
        guard plan != nil || given("email") != nil || source != nil || given("apiKeySource") != nil || elsewhere else { return LocalAgentStatus(.signedOut, models: models) }
        // Signed in by something the person set up, not by a Claude account.
        let other = elsewhere || source == "ANTHROPIC_AUTH_TOKEN" ? LocalAgentText.gateway : given("apiKeySource") != nil && source == nil && given("email") == nil ? LocalAgentText.apiKey : nil
        return LocalAgentStatus(.ready, plan: plan ?? other, models: models)
    }

    private mutating func stream(_ o: JSONObject) -> [LocalAgentAction] {
        guard !(o["parent_tool_use_id"] is String), let e = o["event"] as? JSONObject else { return [] }
        let block = "\(message):\(e["index"] as? Int ?? 0)"
        switch e["type"] as? String {
        case "message_start":
            message = (e["message"] as? JSONObject)?["id"] as? String ?? UUID().uuidString
            streamed.insert(message)
        case "content_block_start":
            guard let b = e["content_block"] as? JSONObject, b["type"] as? String == "tool_use", let id = b["id"] as? String, let name = b["name"] as? String else { break }
            return [.event(.tool(id: id, name: Wire.tool(name), detail: nil, state: .running))]
        case "content_block_delta":
            guard let d = e["delta"] as? JSONObject else { break }
            if let t = d["text"] as? String, !t.isEmpty { return [.event(.text(t, block: block))] }
            if let t = d["thinking"] as? String, !t.isEmpty { return [.event(.thinking(t, block: block))] }
        default: break
        }
        return []
    }

    private mutating func assistant(_ o: JSONObject) -> [LocalAgentAction] {
        guard !(o["parent_tool_use_id"] is String), let m = o["message"] as? JSONObject else { return [] }
        if o["error"] as? String == "authentication_failed" { signedOut = true; return [] }
        let id = m["id"] as? String ?? ""
        var out: [LocalAgentAction] = []
        for (i, b) in ((m["content"] as? [JSONObject]) ?? []).enumerated() {
            if b["type"] as? String == "tool_use", let call = b["id"] as? String, let name = b["name"] as? String {
                out.append(.event(.tool(id: call, name: Wire.tool(name), detail: Wire.detail(b["input"]), state: .running)))
            } else if !streamed.contains(id), let t = b["text"] as? String, !t.isEmpty {
                out.append(.event(.text(t, block: "\(id):\(i)")))
            }
        }
        return out
    }

    private func results(_ o: JSONObject) -> [LocalAgentAction] {
        guard !(o["parent_tool_use_id"] is String), let content = (o["message"] as? JSONObject)?["content"] as? [JSONObject] else { return [] }
        return content.compactMap { b in
            guard b["type"] as? String == "tool_result", let id = b["tool_use_id"] as? String else { return nil }
            return .event(.tool(id: id, name: "", detail: nil, state: b["is_error"] as? Bool == true ? .failed : .done))
        }
    }

    private mutating func result(_ o: JSONObject) -> [LocalAgentAction] {
        defer { stopping = false }
        var out: [LocalAgentAction] = []
        if let id = o["session_id"] as? String { out.append(.event(.session(id))) }
        let text = o["result"] as? String ?? (o["errors"] as? [String])?.first ?? ""
        let failed = o["is_error"] as? Bool == true || (o["subtype"] as? String).map { $0 != "success" } ?? false
        let end: LocalAgentEnd = if stopping { .stopped }
            else if signedOut || (failed && Wire.signedOut(text)) { .signedOut }
            else if failed { .failed(text.isEmpty ? "Claude Code stopped before it finished." : text) }
            else { .done }
        return out + [.event(.finished(end))]
    }
}

// MARK: - Codex

/// `codex app-server`: JSON-RPC lines, one thread per chat.
struct CodexDriver: LocalAgentDriver {
    let setup: LocalAgentSetup
    private var next = 0
    private var waiting: [Int: Step] = [:]
    private var thread: String?
    private var turn: String?
    private var prompt: LocalAgentPrompt?
    private var working = false
    private var stopping = false
    private var streamed: Set<String> = []
    private var status = LocalAgentStatus(.ready)
    private var lastError: String?

    private enum Step { case initialize, account, models, config, thread, turn, other }

    init(_ setup: LocalAgentSetup) { self.setup = setup }

    /// Codex's own abilities, off in Tangent: only Tangent's tools stay.
    static let features = ["shell_tool", "unified_exec", "apps", "plugins", "hooks", "multi_agent", "image_generation", "view_image", "browser_use", "browser_use_external",
                           "computer_use", "in_app_browser", "goals", "memories", "sleep_tool", "tool_suggest", "code_mode"]

    private mutating func request(_ method: String, _ params: JSONObject, _ step: Step) -> LocalAgentAction {
        next += 1
        waiting[next] = step
        return Wire.line(["id": next, "method": method, "params": params])
    }

    mutating func open() -> [LocalAgentAction] {
        [request("initialize", ["clientInfo": ["name": "tangent", "title": "Tangent", "version": "1"], "capabilities": ["experimentalApi": true]], .initialize)]
    }

    mutating func send(_ p: LocalAgentPrompt) -> [LocalAgentAction] {
        working = true
        stopping = false
        lastError = nil
        prompt = p
        return start()
    }

    /// Start the turn once the thread is there.
    private mutating func start() -> [LocalAgentAction] {
        guard let thread, let p = prompt else { return [] }
        prompt = nil
        if stopping { return finish(.stopped) }
        let input: [JSONObject] = [["type": "text", "text": p.text]] + p.images.map { ["type": "localImage", "path": $0.path] }
        var params: JSONObject = ["threadId": thread, "input": input, "summary": "auto", "approvalPolicy": "never", "sandboxPolicy": ["type": "readOnly"],
                                  // No place to run or write anything. Continuing a chat takes this here only.
                                  "environments": [Any]()]
        if let m = setup.model { params["model"] = m }
        if let e = setup.effort { params["effort"] = e }
        return [request("turn/start", params, .turn)]
    }

    mutating func stop() -> [LocalAgentAction] {
        guard working else { return [] }
        stopping = true
        // Before the turn has an id there is nothing to interrupt yet: `turn/started` does it.
        guard let thread, let turn else { return [] }
        return [request("turn/interrupt", ["threadId": thread, "turnId": turn], .other)]
    }

    private mutating func finish(_ end: LocalAgentEnd) -> [LocalAgentAction] {
        guard working else { return [] }
        working = false
        stopping = false
        turn = nil
        return [.event(.finished(end))]
    }

    private mutating func fail(_ text: String) -> [LocalAgentAction] {
        finish(stopping ? .stopped : Wire.signedOut(text) ? .signedOut : .failed(text))
    }

    /// Thread settings. The person's own tool servers are switched off by name.
    static func config(_ setup: LocalAgentSetup, others: [String]) -> JSONObject {
        // Codex always adds the person's own AGENTS.md. The standing instructions say it isn't about this.
        var c: JSONObject = ["web_search": "disabled", "project_doc_max_bytes": 0, "include_apps_instructions": false, "skills.include_instructions": false,
                             "include_permissions_instructions": false, "include_environment_context": false, "include_collaboration_mode_instructions": false,
                             "agents.enabled": false]
        for f in features { c["features.\(f)"] = false }
        for name in others where name != "tangent" && !name.contains(".") { c["mcp_servers.\(name).enabled"] = false }
        if let server = setup.server {
            c["mcp_servers.tangent"] = ["url": server.absoluteString, "bearer_token_env_var": LocalAgentSetup.tokenVariable, "default_tools_approval_mode": "approve"]
        }
        return c
    }

    private mutating func openThread(_ others: [String]) -> LocalAgentAction {
        var params: JSONObject = ["cwd": setup.directory, "approvalPolicy": "never", "approvalsReviewer": "user", "sandbox": "read-only", "config": Self.config(setup, others: others)]
        if setup.resume == nil { params["environments"] = [Any]() }
        if !setup.system.isEmpty { params["baseInstructions"] = setup.system }
        if let m = setup.model { params["model"] = m }
        if let r = setup.resume {
            params["threadId"] = r
            params["excludeTurns"] = true
            return request("thread/resume", params, .thread)
        }
        return request("thread/start", params, .thread)
    }

    mutating func receive(_ line: String) -> [LocalAgentAction] {
        guard let o = Wire.object(line) else { return [] }
        let method = o["method"] as? String
        if let method, let id = o["id"] { return [Self.refuse(method, id)] }
        if let method { return notice(method, o["params"] as? JSONObject ?? [:]) }
        guard let id = o["id"] as? Int, let step = waiting.removeValue(forKey: id) else { return [] }
        if let e = o["error"] as? JSONObject { return failed(step, e["message"] as? String ?? "Codex refused the request.") }
        return answered(step, o["result"] as? JSONObject ?? [:])
    }

    /// Codex asks before it runs, writes or reaches further. In Tangent the answer is no.
    static func refuse(_ method: String, _ id: Any) -> LocalAgentAction {
        switch method {
        case "item/commandExecution/requestApproval", "item/fileChange/requestApproval": Wire.line(["id": id, "result": ["decision": "decline"]])
        case "applyPatchApproval", "execCommandApproval": Wire.line(["id": id, "result": ["decision": "denied"]])
        case "mcpServer/elicitation/request": Wire.line(["id": id, "result": ["action": "decline"]])
        default: Wire.line(["id": id, "error": ["code": -32601, "message": "Not available in Tangent"] as JSONObject])
        }
    }

    private mutating func failed(_ step: Step, _ message: String) -> [LocalAgentAction] {
        switch step {
        case .config: return [openThread([])]
        case .thread:
            return fail(setup.resume != nil && !Wire.signedOut(message) ? "Codex can't continue this chat. Start a new one." : message)
        case .account, .models, .initialize:
            status.state = Wire.signedOut(message) ? .signedOut : .broken("Codex didn't answer as expected")
            return [.event(.status(status))] + fail(message)
        case .turn: return fail(message)
        case .other: return []
        }
    }

    private mutating func answered(_ step: Step, _ r: JSONObject) -> [LocalAgentAction] {
        switch step {
        case .initialize:
            let hello = Wire.line(["method": "initialized"])
            return setup.server == nil ? [hello, request("account/read", ["refreshToken": false], .account)] : [hello, request("config/read", ["includeLayers": false], .config)]
        case .account:
            if let a = r["account"] as? JSONObject {
                status.plan = a["type"] as? String == "chatgpt" ? LocalAgentText.plan(a["planType"] as? String) : LocalAgentText.apiKey
            } else if r["requiresOpenaiAuth"] as? Bool != false {
                status.state = .signedOut
            }
            return [request("model/list", [:], .models)]
        case .models:
            status.models = ((r["data"] as? [JSONObject]) ?? []).compactMap { m in
                guard let id = m["model"] as? String ?? m["id"] as? String, m["hidden"] as? Bool != true else { return nil }
                let efforts = ((m["supportedReasoningEfforts"] as? [JSONObject]) ?? []).compactMap { $0["reasoningEffort"] as? String }
                return LocalAgentModel(id: id, title: LocalAgentText.model(m["displayName"] as? String ?? id), efforts: efforts,
                                       defaultEffort: m["defaultReasoningEffort"] as? String, isDefault: m["isDefault"] as? Bool ?? false)
            }
            return [.event(.status(status))]
        case .config:
            let servers = (r["config"] as? JSONObject)?["mcp_servers"] as? JSONObject ?? [:]
            return [openThread(servers.keys.sorted())]
        case .thread:
            guard let id = (r["thread"] as? JSONObject)?["id"] as? String else { return fail("Codex didn't start a chat.") }
            thread = id
            return [.event(.session(id))] + start()
        case .turn:
            if turn == nil, working { turn = (r["turn"] as? JSONObject)?["id"] as? String }
            return []
        case .other: return []
        }
    }

    private mutating func notice(_ method: String, _ p: JSONObject) -> [LocalAgentAction] {
        if let t = p["threadId"] as? String, let thread, t != thread { return [] }
        let item = p["item"] as? JSONObject ?? [:]
        let id = p["itemId"] as? String ?? item["id"] as? String ?? ""
        switch method {
        case "turn/started":
            guard working else { return [] }
            turn = (p["turn"] as? JSONObject)?["id"] as? String ?? turn
            return stopping ? stop() : []
        case "item/agentMessage/delta":
            guard let t = p["delta"] as? String, !t.isEmpty else { return [] }
            streamed.insert(id)
            return [.event(.text(t, block: id))]
        case "item/reasoning/summaryTextDelta":
            guard let t = p["delta"] as? String, !t.isEmpty else { return [] }
            return [.event(.thinking(t, block: "\(id):\(p["summaryIndex"] as? Int ?? 0)"))]
        case "item/started", "item/completed": return changed(item, id, ended: method == "item/completed")
        case "error":
            guard p["willRetry"] as? Bool != true else { return [] }
            lastError = (p["error"] as? JSONObject)?["message"] as? String
            return []
        case "turn/completed":
            let t = p["turn"] as? JSONObject ?? [:]
            switch t["status"] as? String {
            case "interrupted": return finish(.stopped)
            case "failed": return fail((t["error"] as? JSONObject)?["message"] as? String ?? lastError ?? "Codex stopped before it finished.")
            default: return finish(stopping ? .stopped : .done)
            }
        default: return []
        }
    }

    private mutating func changed(_ item: JSONObject, _ id: String, ended: Bool) -> [LocalAgentAction] {
        let state: LocalAgentEvent.ToolState = !ended ? .running : item["status"] as? String == "failed" || item["status"] as? String == "declined" ? .failed : .done
        switch item["type"] as? String {
        case "agentMessage":
            guard ended, !streamed.contains(id), let t = item["text"] as? String, !t.isEmpty else { return [] }
            return [.event(.text(t, block: id))]
        case "mcpToolCall":
            return [.event(.tool(id: id, name: Wire.tool(item["tool"] as? String ?? ""), detail: Wire.detail(item["arguments"]), state: state))]
        case "commandExecution": return [.event(.tool(id: id, name: "command", detail: (item["command"] as? String).map { String($0.prefix(120)) }, state: state))]
        case "webSearch": return [.event(.tool(id: id, name: "web_search", detail: item["query"] as? String, state: state))]
        default: return []
        }
    }
}

// MARK: - Agent Client Protocol

/// Any agent that speaks ACP (agentclientprotocol.com): JSON-RPC lines, one session per chat.
struct ACPDriver: LocalAgentDriver {
    let setup: LocalAgentSetup
    private var next = 0
    private var waiting: [Int: Step] = [:]
    private var session: String?
    private var prompt: LocalAgentPrompt?
    private var first = true
    private var working = false
    private var stopping = false
    /// Loading a chat repeats it. What it repeats is already on screen.
    private var loading = false
    private var block = 0
    private var lastKind = ""
    /// Tool calls that are Tangent's, by what the agent said when it started them.
    private var names: [String: String] = [:]

    private enum Step { case initialize, session, setting, prompt }

    init(_ setup: LocalAgentSetup) { self.setup = setup }

    private mutating func request(_ method: String, _ params: JSONObject, _ step: Step) -> LocalAgentAction {
        next += 1
        waiting[next] = step
        return Wire.line(["jsonrpc": "2.0", "id": next, "method": method, "params": params])
    }

    mutating func open() -> [LocalAgentAction] {
        // No files and no terminal: Tangent offers neither.
        [request("initialize", ["protocolVersion": 1, "clientCapabilities": ["fs": ["readTextFile": false, "writeTextFile": false], "terminal": false] as JSONObject,
                                "clientInfo": ["name": "tangent", "title": "Tangent", "version": "1"]], .initialize)]
    }

    mutating func send(_ p: LocalAgentPrompt) -> [LocalAgentAction] {
        working = true
        stopping = false
        prompt = p
        return start()
    }

    private mutating func start() -> [LocalAgentAction] {
        guard let session, !waiting.values.contains(.setting), var p = prompt else { return [] }
        prompt = nil
        if stopping { return finish(.stopped) }
        // ACP has no place for standing instructions, so the first message carries them.
        if first, setup.resume == nil, !setup.system.isEmpty { p.text = setup.system + "\n\n---\n\n" + p.text }
        first = false
        block += 1
        let content: [JSONObject] = [["type": "text", "text": p.text]] + p.images.map { ["type": "image", "mimeType": $0.mime, "data": $0.base64] }
        return [request("session/prompt", ["sessionId": session, "prompt": content], .prompt)]
    }

    mutating func stop() -> [LocalAgentAction] {
        guard working else { return [] }
        stopping = true
        guard let session, waiting.values.contains(.prompt) else { return [] }
        return [Wire.line(["jsonrpc": "2.0", "method": "session/cancel", "params": ["sessionId": session]])]
    }

    private mutating func finish(_ end: LocalAgentEnd) -> [LocalAgentAction] {
        guard working else { return [] }
        working = false
        stopping = false
        return [.event(.finished(end))]
    }

    mutating func receive(_ line: String) -> [LocalAgentAction] {
        guard let o = Wire.object(line) else { return [] }
        let params = o["params"] as? JSONObject ?? [:]
        if let method = o["method"] as? String {
            if let id = o["id"] { return [answer(method, id, params)] }
            return method == "session/update" && !loading ? update(params["update"] as? JSONObject ?? [:]) : []
        }
        guard let id = o["id"] as? Int, let step = waiting.removeValue(forKey: id) else { return [] }
        if let e = o["error"] as? JSONObject { return failed(step, e) }
        return answered(step, o["result"] as? JSONObject ?? [:])
    }

    private mutating func failed(_ step: Step, _ e: JSONObject) -> [LocalAgentAction] {
        let message = e["message"] as? String ?? "The agent refused the request."
        let out = e["code"] as? Int == -32000 || Wire.signedOut(message)
        switch step {
        case .setting: return start()  // It keeps its own model.
        case .prompt: return finish(stopping ? .stopped : out ? .signedOut : .failed(message))
        case .initialize, .session:
            loading = false
            let text = setup.resume != nil && !out ? "The agent can't continue this chat. Start a new one." : message
            return [.event(.status(LocalAgentStatus(out ? .signedOut : .broken("The agent didn't answer as expected"))))] + finish(out ? .signedOut : .failed(text))
        }
    }

    private mutating func answered(_ step: Step, _ r: JSONObject) -> [LocalAgentAction] {
        switch step {
        case .initialize:
            let can = r["agentCapabilities"] as? JSONObject ?? [:]
            var servers: [JSONObject] = []
            if let server = setup.server {
                guard (can["mcpCapabilities"] as? JSONObject)?["http"] as? Bool == true else {
                    let why = "This agent can't use Tangent's tools yet"
                    return [.event(.status(LocalAgentStatus(.broken(why))))] + finish(.failed(why + "."))
                }
                servers = [["type": "http", "name": "tangent", "url": server.absoluteString, "headers": [["name": "Authorization", "value": "Bearer \(setup.token ?? "")"]]]]
            }
            var params: JSONObject = ["cwd": setup.directory, "mcpServers": servers]
            guard let resume = setup.resume else { return [request("session/new", params, .session)] }
            params["sessionId"] = resume
            session = resume
            if (can["sessionCapabilities"] as? JSONObject)?["resume"] != nil { return [request("session/resume", params, .session)] }
            guard can["loadSession"] as? Bool == true else { return finish(.failed("This agent can't continue an earlier chat. Start a new one.")) }
            loading = true
            return [request("session/load", params, .session)]
        case .session:
            loading = false
            session = r["sessionId"] as? String ?? session
            guard let session else { return finish(.failed("The agent didn't start a chat.")) }
            let options = r["configOptions"] as? [JSONObject] ?? []
            var out: [LocalAgentAction] = [.event(.session(session)), .event(.status(LocalAgentStatus(.ready, models: Self.models(options, r["models"] as? JSONObject))))]
            guard setup.server != nil else { return out }
            if let m = setup.model {
                if let o = Self.option(options, "model") {
                    if o["currentValue"] as? String != m { out.append(request("session/set_config_option", ["sessionId": session, "configId": o["id"] ?? "model", "value": m], .setting)) }
                } else if r["models"] != nil {
                    out.append(request("session/set_model", ["sessionId": session, "modelId": m], .setting))
                }
            }
            if let e = setup.effort, let o = Self.option(options, "thought_level"), o["currentValue"] as? String != e {
                out.append(request("session/set_config_option", ["sessionId": session, "configId": o["id"] ?? "thought_level", "value": e], .setting))
            }
            return out + start()
        case .setting: return start()
        case .prompt:
            switch r["stopReason"] as? String {
            case "cancelled": return finish(.stopped)
            case "refusal": return finish(.failed("The agent declined to answer."))
            case "max_tokens", "max_turn_requests": return finish(.failed("The agent stopped at its own limit before it finished."))
            default: return finish(stopping ? .stopped : .done)
            }
        }
    }

    private static func option(_ options: [JSONObject], _ category: String) -> JSONObject? {
        options.first { $0["category"] as? String == category && $0["type"] as? String == "select" }
    }

    /// Choices can be a list, or groups of lists.
    private static func choices(_ o: JSONObject?) -> [JSONObject] {
        ((o?["options"] as? [JSONObject]) ?? []).flatMap { ($0["options"] as? [JSONObject]) ?? [$0] }
    }

    static func models(_ options: [JSONObject], _ legacy: JSONObject?) -> [LocalAgentModel] {
        let level = option(options, "thought_level")
        let efforts = choices(level).compactMap { $0["value"] as? String }
        if let o = option(options, "model") {
            return choices(o).compactMap { c in
                guard let id = c["value"] as? String else { return nil }
                return LocalAgentModel(id: id, title: c["name"] as? String ?? id, efforts: efforts, defaultEffort: level?["currentValue"] as? String, isDefault: id == o["currentValue"] as? String)
            }
        }
        return ((legacy?["availableModels"] as? [JSONObject]) ?? []).compactMap { m in
            guard let id = m["modelId"] as? String else { return nil }
            return LocalAgentModel(id: id, title: m["name"] as? String ?? id, efforts: efforts, defaultEffort: level?["currentValue"] as? String, isDefault: id == legacy?["currentModelId"] as? String)
        }
    }

    /// Yes to Tangent's own tools, no to everything else.
    private func answer(_ method: String, _ id: Any, _ p: JSONObject) -> LocalAgentAction {
        guard method == "session/request_permission" else {
            return Wire.line(["jsonrpc": "2.0", "id": id, "error": ["code": -32601, "message": "Not available in Tangent"] as JSONObject])
        }
        let call = p["toolCall"] as? JSONObject ?? [:]
        let name = (call["toolCallId"] as? String).flatMap { names[$0] } ?? call["title"] as? String ?? ""
        let mine = !stopping && Self.isTangent(name, kind: call["kind"] as? String)
        let options = p["options"] as? [JSONObject] ?? []
        let pick = (mine ? ["allow_once", "allow_always"] : ["reject_once", "reject_always"]).lazy.compactMap { kind in options.first { $0["kind"] as? String == kind } }.first
        let outcome: JSONObject = pick.flatMap { $0["optionId"] }.map { ["outcome": "selected", "optionId": $0] } ?? ["outcome": "cancelled"]
        return Wire.line(["jsonrpc": "2.0", "id": id, "result": ["outcome": outcome]])
    }

    static func isTangent(_ name: String, kind: String?) -> Bool {
        if let kind, ["execute", "edit", "delete", "move"].contains(kind) { return false }
        return ["mcp__tangent__", "tangent__", "tangent_", "tangent."].contains { name.hasPrefix($0) }
    }

    private mutating func update(_ u: JSONObject) -> [LocalAgentAction] {
        guard let kind = u["sessionUpdate"] as? String else { return [] }
        switch kind {
        case "agent_message_chunk", "agent_thought_chunk":
            guard let t = (u["content"] as? JSONObject)?["text"] as? String, !t.isEmpty else { return [] }
            if lastKind != kind { block += 1; lastKind = kind }
            let id = u["messageId"] as? String ?? "\(block)"
            return [.event(kind == "agent_message_chunk" ? .text(t, block: id) : .thinking(t, block: id))]
        case "tool_call", "tool_call_update":
            guard let id = u["toolCallId"] as? String else { return [] }
            lastKind = kind
            if let title = u["title"] as? String, names[id] == nil { names[id] = title }
            let state: LocalAgentEvent.ToolState = switch u["status"] as? String {
            case "completed": .done
            case "failed": .failed
            default: .running
            }
            return [.event(.tool(id: id, name: Wire.tool(names[id] ?? ""), detail: Wire.detail(u["rawInput"]), state: state))]
        default: return []
        }
    }
}
